use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::{
        render_asset::RenderAssets,
        render_resource::{
            BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode,
            PollType, TexelCopyBufferInfo, TexelCopyBufferLayout, TextureDimension,
            TextureFormat, TextureUsages,
        },
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
        Extract, Render, RenderApp, RenderSystems,
    },
};
use std::time::Duration;

/// Resource in main world: render config
#[derive(Resource, Clone)]
pub struct HeadlessRenderConfig {
    pub image_handle: Handle<Image>,
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
}

/// Resource in render world: extracted config
#[derive(Resource, Clone)]
struct RenderWorldConfig {
    image_handle: Handle<Image>,
    width: u32,
    height: u32,
}

/// Channel sender in render world
#[derive(Resource)]
struct RenderWorldSender(crossbeam_channel::Sender<(u32, Vec<u8>)>);

/// Channel receiver in main world
#[derive(Resource)]
pub(crate) struct MainWorldReceiver(crossbeam_channel::Receiver<(u32, Vec<u8>)>);

/// Whether all GLB assets are loaded (main world)
#[derive(Resource)]
pub struct GlbAssetsReady(pub bool);

/// Extracted readiness flag (render world) — true when camera is repositioned
#[derive(Resource)]
struct RenderWorldSceneReady(bool);

/// Render phase state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderPhase {
    /// Waiting for GLB assets to load.
    Loading,
    /// Set up transforms for current frame (camera, objects, lights).
    SetupFrame,
    /// Let the renderer stabilize after transform changes.
    Warmup,
    /// Accumulate pathtracer samples.
    Accumulating,
    /// Capture the rendered frame from GPU.
    Capturing,
    /// All frames done.
    Done,
}

/// Main-world resource tracking animation/rendering state.
#[derive(Resource)]
pub struct AnimationState {
    pub current_output_frame: u32,
    pub total_output_frames: u32,
    pub phase: RenderPhase,
    pub phase_frame_counter: u32,
    pub is_first_frame: bool,
    /// Set to true by update_animated_transforms when it processes SetupFrame.
    pub setup_done: bool,
}

impl AnimationState {
    pub fn new(total_frames: u32) -> Self {
        Self {
            current_output_frame: 0,
            total_output_frames: total_frames,
            phase: RenderPhase::Loading,
            phase_frame_counter: 0,
            is_first_frame: true,
            setup_done: false,
        }
    }
}

/// Extracted render phase and frame index for the render world.
#[derive(Resource, Clone, Copy)]
struct RenderWorldPhase {
    phase: RenderPhase,
    frame_index: u32,
}

/// Create the render target image
pub fn create_render_target_image(
    width: u32,
    height: u32,
    images: &mut Assets<Image>,
) -> Handle<Image> {
    let size = Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };

    let mut image = Image::new_fill(
        size,
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );

    image.texture_descriptor.usage = TextureUsages::COPY_SRC
        | TextureUsages::RENDER_ATTACHMENT
        | TextureUsages::TEXTURE_BINDING;

    images.add(image)
}

pub struct HeadlessCapturePlugin;

impl Plugin for HeadlessCapturePlugin {
    fn build(&self, app: &mut App) {
        let (sender, receiver) = crossbeam_channel::unbounded();

        app.insert_resource(MainWorldReceiver(receiver));

        let render_app = app.sub_app_mut(RenderApp);
        render_app.insert_resource(RenderWorldSender(sender));
        render_app.insert_resource(RenderWorldSceneReady(false));
        render_app.insert_resource(RenderWorldPhase {
            phase: RenderPhase::Loading,
            frame_index: 0,
        });
        render_app.add_systems(
            ExtractSchedule,
            (extract_config, extract_scene_ready, extract_anim_phase),
        );
        render_app.add_systems(Render, capture_frame.in_set(RenderSystems::Cleanup));
    }
}

/// Extract HeadlessRenderConfig from main world to render world
fn extract_config(mut commands: Commands, config: Extract<Option<Res<HeadlessRenderConfig>>>) {
    if let Some(config) = config.as_ref() {
        commands.insert_resource(RenderWorldConfig {
            image_handle: config.image_handle.clone(),
            width: config.width,
            height: config.height,
        });
    }
}

/// Extract GlbAssetsReady from main world to render world as the scene-ready gate.
fn extract_scene_ready(
    mut commands: Commands,
    ready: Extract<Option<Res<GlbAssetsReady>>>,
) {
    if let Some(ready) = ready.as_ref() {
        commands.insert_resource(RenderWorldSceneReady(ready.0));
    }
}

/// Extract animation phase from main world to render world.
fn extract_anim_phase(
    mut commands: Commands,
    anim_state: Extract<Option<Res<AnimationState>>>,
) {
    if let Some(state) = anim_state.as_ref() {
        commands.insert_resource(RenderWorldPhase {
            phase: state.phase,
            frame_index: state.current_output_frame,
        });
    }
}

/// Capture system running in render world after rendering.
/// Only captures when phase is Capturing.
fn capture_frame(
    config: Option<Res<RenderWorldConfig>>,
    scene_ready: Option<Res<RenderWorldSceneReady>>,
    phase: Option<Res<RenderWorldPhase>>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    sender: Res<RenderWorldSender>,
    mut state: Local<CaptureState>,
) {
    let config = match config {
        Some(c) => c,
        None => return,
    };

    // Wait for scene to be fully ready
    let ready = scene_ready.map(|r| r.0).unwrap_or(true);
    if !ready {
        return;
    }

    // Only capture when in Capturing phase
    let phase_info = match phase {
        Some(p) => *p,
        None => return,
    };

    // Update frame index and reset captured flag when frame changes
    if state.frame_index != phase_info.frame_index {
        state.frame_index = phase_info.frame_index;
        state.captured_this_phase = false;
    }

    if phase_info.phase != RenderPhase::Capturing {
        return;
    }

    // Prevent double-capture for the same frame
    if state.captured_this_phase {
        return;
    }

    let gpu_image = match gpu_images.get(&config.image_handle) {
        Some(img) => img,
        None => return,
    };

    let bytes_per_pixel = 4u32;
    let align = 256u32;
    let unpadded_bytes_per_row = config.width * bytes_per_pixel;
    let padded_bytes_per_row = (unpadded_bytes_per_row + align - 1) / align * align;
    let buffer_size = (padded_bytes_per_row * config.height) as u64;

    let buffer = render_device.create_buffer(&BufferDescriptor {
        label: Some("headless_capture_buffer"),
        size: buffer_size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder =
        render_device.create_command_encoder(&CommandEncoderDescriptor { label: None });

    encoder.copy_texture_to_buffer(
        gpu_image.texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: None,
            },
        },
        Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        },
    );

    render_queue.submit(std::iter::once(encoder.finish()));

    // Map and read back
    let buffer_slice = buffer.slice(..);
    let (tx, rx) = crossbeam_channel::bounded(1);
    buffer_slice.map_async(MapMode::Read, move |result| {
        let _ = tx.send(result);
    });

    let _ = render_device.poll(PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(30)),
    });

    if let Ok(Ok(())) = rx.recv() {
        let data = buffer_slice.get_mapped_range();
        let unpadded = unpadded_bytes_per_row as usize;
        let padded = padded_bytes_per_row as usize;

        let mut result = Vec::with_capacity(unpadded * config.height as usize);
        for row in 0..config.height as usize {
            let start = row * padded;
            let end = start + unpadded;
            result.extend_from_slice(&data[start..end]);
        }

        drop(data);
        buffer.unmap();

        let _ = sender.0.send((state.frame_index, result));
        state.captured_this_phase = true;
    }
}

#[derive(Default)]
struct CaptureState {
    frame_index: u32,
    captured_this_phase: bool,
}

/// Advance the animation state machine. Called each Update tick.
pub fn advance_animation_state(
    mut anim_state: ResMut<AnimationState>,
    ready: Res<GlbAssetsReady>,
) {
    match anim_state.phase {
        RenderPhase::Loading => {
            if ready.0 {
                anim_state.phase = RenderPhase::SetupFrame;
                anim_state.phase_frame_counter = 0;
                println!(
                    "Starting animation: {} total frames",
                    anim_state.total_output_frames
                );
            }
        }
        RenderPhase::SetupFrame => {
            // SetupFrame is handled by update_animated_transforms (runs before this).
            // Only transition to Warmup after transforms have been applied.
            if anim_state.setup_done {
                anim_state.phase = RenderPhase::Warmup;
                anim_state.phase_frame_counter = 0;
                anim_state.setup_done = false;
            }
        }
        RenderPhase::Warmup => {
            anim_state.phase_frame_counter += 1;
            let warmup_frames = if anim_state.is_first_frame { 20 } else { 3 };
            if anim_state.phase_frame_counter >= warmup_frames {
                anim_state.phase = RenderPhase::Accumulating;
                anim_state.phase_frame_counter = 0;
            }
        }
        RenderPhase::Accumulating => {
            anim_state.phase_frame_counter += 1;
            // Transition to Capturing is handled by check_accumulation system.
        }
        RenderPhase::Capturing => {
            // Wait for the render world to capture and send data.
            // Transition handled by receive_and_save_frame.
        }
        RenderPhase::Done => {
            // Nothing to do.
        }
    }
}

/// System to check accumulation progress and transition to Capturing.
pub fn check_accumulation(
    mut anim_state: ResMut<AnimationState>,
    config: Option<Res<HeadlessRenderConfig>>,
) {
    if anim_state.phase != RenderPhase::Accumulating {
        return;
    }

    let samples = config.map(|c| c.samples).unwrap_or(1);
    if anim_state.phase_frame_counter >= samples {
        anim_state.phase = RenderPhase::Capturing;
        anim_state.phase_frame_counter = 0;
    }
}

/// Generate the output path for a given frame.
fn output_path_for_frame(base_path: &str, frame_idx: u32, total_frames: u32) -> String {
    if total_frames <= 1 {
        return base_path.to_string();
    }

    let pad_width = std::cmp::max(3, format!("{}", total_frames - 1).len());

    if let Some(dot_pos) = base_path.rfind('.') {
        let (stem, ext) = base_path.split_at(dot_pos);
        format!("{}_{:0>width$}{}", stem, frame_idx, ext, width = pad_width)
    } else {
        format!("{}_{:0>width$}", base_path, frame_idx, width = pad_width)
    }
}

pub(crate) fn receive_and_save_frame(
    receiver: Res<MainWorldReceiver>,
    config: Option<Res<HeadlessRenderConfig>>,
    mut anim_state: ResMut<AnimationState>,
) {
    if anim_state.phase == RenderPhase::Done {
        return;
    }

    let config = match config {
        Some(c) => c,
        None => return,
    };

    if let Ok((frame_idx, data)) = receiver.0.try_recv() {
        let output_path = output_path_for_frame(
            &config.output_path,
            frame_idx,
            anim_state.total_output_frames,
        );
        info!("Saving frame {} to {}", frame_idx, output_path);
        save_png(&data, config.width, config.height, &output_path);

        // Advance to next frame
        anim_state.current_output_frame += 1;
        anim_state.is_first_frame = false;

        if anim_state.current_output_frame >= anim_state.total_output_frames {
            anim_state.phase = RenderPhase::Done;
            println!(
                "Animation complete: {} frames rendered",
                anim_state.total_output_frames
            );
            unsafe { libc::_exit(0) };
        } else {
            // Move to SetupFrame for the next output frame
            anim_state.phase = RenderPhase::SetupFrame;
            anim_state.phase_frame_counter = 0;
            anim_state.setup_done = false;
        }
    }
}

fn save_png(data: &[u8], width: u32, height: u32, path: &str) {
    let mut pixel_data = data.to_vec();
    // TODO: this is a bandaid, lets try to fix the root cause
    //let total = remove_fireflies(&mut pixel_data, width, height);
    //if total > 0 {
    //    println!("Firefly filter: removed {} bright outlier pixels", total);
    //}
    let img: image::RgbaImage =
        image::ImageBuffer::from_raw(width, height, pixel_data).expect("Invalid image buffer");
    img.save(path).expect("Failed to save PNG");
    println!("Saved {} ({}x{})", path, width, height);
}

/// Remove firefly pixels (isolated bright outliers) from rendered image data.
/// Compares each pixel's luminance against its 3x3 neighborhood median.
/// Pixels significantly brighter than their surroundings are replaced
/// with the median color of their neighbors.
/// Runs two passes to handle clusters of adjacent fireflies.
fn remove_fireflies(data: &mut [u8], width: u32, height: u32) -> u32 {
    let w = width as usize;
    let h = height as usize;
    let bpp = 4usize;

    if w < 3 || h < 3 {
        return 0;
    }

    let mut total_removed = 0u32;

    // Two passes: second pass catches fireflies that were shielded by
    // adjacent fireflies in the first pass.
    for _pass in 0..2 {
        let original = data.to_vec();

        let luminance = |src: &[u8], idx: usize| -> f32 {
            0.2126 * src[idx] as f32
                + 0.7152 * src[idx + 1] as f32
                + 0.0722 * src[idx + 2] as f32
        };

        let mut pass_count = 0u32;

        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let idx = (y * w + x) * bpp;
                let center_lum = luminance(&original, idx);

                // Gather 8 neighbor luminances and pixel indices
                let mut nlums = [0.0f32; 8];
                let mut nidxs = [0usize; 8];
                let mut ni = 0;
                for dy in [-1i32, 0, 1] {
                    for dx in [-1i32, 0, 1] {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nidx =
                            ((y as i32 + dy) as usize * w + (x as i32 + dx) as usize) * bpp;
                        nlums[ni] = luminance(&original, nidx);
                        nidxs[ni] = nidx;
                        ni += 1;
                    }
                }

                // Sort luminances to find median and max neighbor
                let mut sorted_lums = nlums;
                sorted_lums.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let median_lum = sorted_lums[4];
                let max_neighbor_lum = sorted_lums[7];

                // Firefly detection: two complementary tests.
                // 1) Median test: center significantly brighter than neighborhood median.
                let median_threshold = (median_lum * 0.3).max(30.0);
                let exceeds_median = center_lum > median_lum + median_threshold;
                // 2) Extreme outlier test: center brighter than ALL neighbors by 25+ units.
                //    Catches isolated fireflies in bright regions where the median test
                //    can't trigger due to the 8-bit ceiling.
                let extreme_outlier = center_lum > max_neighbor_lum + 25.0;

                if exceeds_median || extreme_outlier {
                    // Replace with per-channel median of neighbors
                    let mut rs = [0u8; 8];
                    let mut gs = [0u8; 8];
                    let mut bs = [0u8; 8];
                    for i in 0..8 {
                        rs[i] = original[nidxs[i]];
                        gs[i] = original[nidxs[i] + 1];
                        bs[i] = original[nidxs[i] + 2];
                    }
                    rs.sort();
                    gs.sort();
                    bs.sort();
                    data[idx] = rs[4];
                    data[idx + 1] = gs[4];
                    data[idx + 2] = bs[4];
                    // Alpha channel stays unchanged
                    pass_count += 1;
                }
            }
        }

        total_removed += pass_count;
        if pass_count == 0 {
            break; // No more fireflies found, skip remaining passes
        }
    }

    total_removed
}

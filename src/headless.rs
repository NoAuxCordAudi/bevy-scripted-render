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
    samples: u32,
}

/// Channel sender in render world
#[derive(Resource)]
struct RenderWorldSender(crossbeam_channel::Sender<Vec<u8>>);

/// Channel receiver in main world
#[derive(Resource)]
struct MainWorldReceiver(crossbeam_channel::Receiver<Vec<u8>>);

/// Frame counter in main world
#[derive(Resource)]
struct FrameCount(u32);

/// Whether all GLB assets are loaded (main world)
#[derive(Resource)]
pub struct GlbAssetsReady(pub bool);

/// Extracted readiness flag (render world) — true when camera is repositioned
#[derive(Resource)]
struct RenderWorldSceneReady(bool);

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
        app.insert_resource(FrameCount(0));
        app.add_systems(Update, receive_and_save_image);

        let render_app = app.sub_app_mut(RenderApp);
        render_app.insert_resource(RenderWorldSender(sender));
        render_app.insert_resource(RenderWorldSceneReady(false));
        render_app.add_systems(ExtractSchedule, (extract_config, extract_scene_ready));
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
            samples: config.samples,
        });
    }
}

/// Extract GlbAssetsReady from main world to render world as the scene-ready gate.
/// Frame counting only starts after GLB assets are loaded.
fn extract_scene_ready(
    mut commands: Commands,
    ready: Extract<Option<Res<GlbAssetsReady>>>,
) {
    if let Some(ready) = ready.as_ref() {
        commands.insert_resource(RenderWorldSceneReady(ready.0));
    }
}

/// Capture system running in render world after rendering
fn capture_frame(
    config: Option<Res<RenderWorldConfig>>,
    scene_ready: Option<Res<RenderWorldSceneReady>>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    sender: Res<RenderWorldSender>,
    mut state: Local<CaptureState>,
) {
    if state.captured {
        return;
    }

    let config = match config {
        Some(c) => c,
        None => return,
    };

    // Wait for scene to be fully ready (GLB loaded + camera repositioned)
    let ready = scene_ready.map(|r| r.0).unwrap_or(true);
    if !ready {
        return;
    }

    state.frame_count += 1;

    // Wait warmup frames + samples for pathtracer accumulation
    let required_frames = 20 + config.samples;
    if state.frame_count < required_frames {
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

        let _ = sender.0.send(result);
        state.captured = true;
    }
}

#[derive(Default)]
struct CaptureState {
    frame_count: u32,
    captured: bool,
}

fn receive_and_save_image(
    receiver: Res<MainWorldReceiver>,
    config: Option<Res<HeadlessRenderConfig>>,
    mut frame_count: ResMut<FrameCount>,
) {
    frame_count.0 += 1;

    let config = match config {
        Some(c) => c,
        None => return,
    };

    if let Ok(data) = receiver.0.try_recv() {
        info!("Saving render to {}", config.output_path);
        save_png(&data, config.width, config.height, &config.output_path);
        // Immediately terminate without running atexit handlers or destructors.
        // std::process::exit() still runs C atexit handlers, which can trigger
        // Vulkan driver crashes when wgpu's GPU resources are cleaned up.
        // libc::_exit() bypasses all of that.
        unsafe { libc::_exit(0) };
    }
}

fn save_png(data: &[u8], width: u32, height: u32, path: &str) {
    let img: image::RgbaImage =
        image::ImageBuffer::from_raw(width, height, data.to_vec()).expect("Invalid image buffer");
    img.save(path).expect("Failed to save PNG");
    println!("Saved {} ({}x{})", path, width, height);
}

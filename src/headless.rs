use bevy::{
    app::AppExit,
    prelude::*,
    render::{
        render_asset::{RenderAssetUsages, RenderAssets},
        render_resource::{
            BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, ImageCopyBuffer,
            ImageDataLayout, Maintain, MapMode, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
        Extract, Render, RenderApp, RenderSet,
    },
};

/// Resource in main world: render config
#[derive(Resource, Clone)]
pub struct HeadlessRenderConfig {
    pub image_handle: Handle<Image>,
    pub output_path: String,
    pub width: u32,
    pub height: u32,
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

/// Extracted readiness flag (render world)
#[derive(Resource)]
struct RenderWorldAssetsReady(bool);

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
        render_app.insert_resource(RenderWorldAssetsReady(false));
        render_app.add_systems(ExtractSchedule, (extract_config, extract_assets_ready));
        render_app.add_systems(Render, capture_frame.in_set(RenderSet::Cleanup));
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

/// Extract GlbAssetsReady from main world to render world
fn extract_assets_ready(
    mut commands: Commands,
    ready: Extract<Option<Res<GlbAssetsReady>>>,
) {
    if let Some(ready) = ready.as_ref() {
        commands.insert_resource(RenderWorldAssetsReady(ready.0));
    }
}

/// Capture system running in render world after rendering
fn capture_frame(
    config: Option<Res<RenderWorldConfig>>,
    assets_ready: Option<Res<RenderWorldAssetsReady>>,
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

    // Wait for GLB assets to be fully loaded before starting countdown
    let ready = assets_ready.map(|r| r.0).unwrap_or(true);
    if !ready {
        return;
    }

    state.frame_count += 1;
    if state.frame_count < 20 {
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
        ImageCopyBuffer {
            buffer: &buffer,
            layout: ImageDataLayout {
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

    render_device.poll(Maintain::Wait);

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
    mut exit: EventWriter<AppExit>,
) {
    frame_count.0 += 1;

    let config = match config {
        Some(c) => c,
        None => return,
    };

    if let Ok(data) = receiver.0.try_recv() {
        info!("Saving render to {}", config.output_path);
        save_png(&data, config.width, config.height, &config.output_path);
        exit.send(AppExit::Success);
    }
}

fn save_png(data: &[u8], width: u32, height: u32, path: &str) {
    let img: image::RgbaImage =
        image::ImageBuffer::from_raw(width, height, data.to_vec()).expect("Invalid image buffer");
    img.save(path).expect("Failed to save PNG");
    println!("Saved {} ({}x{})", path, width, height);
}

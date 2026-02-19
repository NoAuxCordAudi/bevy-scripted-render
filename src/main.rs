mod glist;
mod headless;
mod scene;
mod sensor;
mod xml_helpers;

use anyhow::Result;
use bevy::app::ScheduleRunnerPlugin;
use bevy::asset::UntypedHandle;
use bevy::camera::{CameraMainTextureUsages, ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::TextureUsages;
use bevy::solari::pathtracer::{Pathtracer, PathtracingPlugin};
use bevy::mesh::Indices;
use bevy::solari::prelude::RaytracingMesh3d;
use bevy::solari::SolariPlugins;
use bevy::window::{ExitCondition, WindowPlugin};
use bevy::winit::WinitPlugin;
use clap::Parser;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(name = "bevy-scripted-render")]
#[command(about = "Render GLIST 3D scenes to PNG using Bevy")]
struct Cli {
    /// Input GLIST XML file
    input: String,

    /// Output PNG file path
    #[arg(short, long, default_value = "output.png")]
    output: String,

    /// Sensor parameter XML file
    #[arg(long)]
    sensor: String,
}

/// Resource holding the parsed GLIST scene and CLI config
#[derive(Resource)]
struct SceneConfig {
    glist: glist::GeometryList,
    output: String,
    sensor: sensor::SensorConfig,
}

#[derive(Resource, Default)]
struct GlbLoadTracker {
    handles: Vec<UntypedHandle>,
}

/// Tracks whether at least one GLB mesh has been tagged with RaytracingMesh3d
#[derive(Resource, Default)]
struct GlbMeshTagged(bool);

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Compute asset base directory from the GLIST file path
    let input_path = PathBuf::from(&cli.input);
    let asset_dir = input_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."));

    // Read and parse GLIST file
    let xml = std::fs::read_to_string(&cli.input)
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", cli.input, e))?;
    let glist_scene = glist::parse_glist(&xml)?;

    println!(
        "Parsed {} objects and {} lights from {}",
        glist_scene.objects.len(),
        glist_scene.lights.len(),
        cli.input
    );

    // Parse sensor file
    let sensor_xml = std::fs::read_to_string(&cli.sensor)
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", cli.sensor, e))?;
    let sensor_config = sensor::parse_sensor(&sensor_xml)?;
    println!(
        "Sensor: {}x{}, focal={:.1}mm, pitch={:.1}um, fov_y={:.2}deg",
        sensor_config.width,
        sensor_config.height,
        sensor_config.focal_length_mm,
        sensor_config.pixel_pitch_um,
        sensor_config.fov_y_radians().to_degrees()
    );

    let config = SceneConfig {
        glist: glist_scene,
        output: cli.output,
        sensor: sensor_config,
    };

    let asset_dir_str = asset_dir.to_string_lossy().to_string();

    App::new()
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    close_when_requested: false,
                    ..default()
                })
                .set(ImagePlugin::default_nearest())
                .set(AssetPlugin {
                    file_path: asset_dir_str,
                    ..default()
                })
                .disable::<WinitPlugin>(),
        )
        .add_plugins(ScheduleRunnerPlugin::run_loop(Duration::ZERO))
        .add_plugins(SolariPlugins)
        .add_plugins(PathtracingPlugin)
        .add_plugins(headless::HeadlessCapturePlugin)
        .insert_resource(config)
        .insert_resource(GlbLoadTracker::default())
        .insert_resource(GlbMeshTagged::default())
        .insert_resource(headless::GlbAssetsReady(false))
        .insert_resource(ClearColor(Color::srgb(0.1, 0.1, 0.15)))
        .add_systems(Startup, setup_scene)
        .add_systems(
            Update,
            (
                add_raytracing_to_glb_meshes,
                check_glb_assets_loaded,
            )
                .chain(),
        )
        .run();

    Ok(())
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    asset_server: Res<AssetServer>,
    config: Res<SceneConfig>,
    mut glb_tracker: ResMut<GlbLoadTracker>,
) {
    // Create render target image
    let image_handle =
        headless::create_render_target_image(config.sensor.width, config.sensor.height, &mut images);

    // Build scene geometry, lights
    let scene_info = scene::build_scene(
        &config.glist,
        &mut commands,
        &mut meshes,
        &mut materials,
        &asset_server,
    );

    // Track pending GLB asset handles
    glb_tracker.handles = scene_info.pending_assets;

    // Camera transform and projection from sensor
    let cam_transform = config.sensor.to_camera_transform();
    let cam_projection = Projection::Perspective(PerspectiveProjection {
        fov: config.sensor.fov_y_radians(),
        aspect_ratio: config.sensor.aspect_ratio(),
        ..default()
    });

    // Spawn camera with pathtracer and render target
    commands.spawn((
        Camera3d::default(),
        Camera::default(),
        RenderTarget::Image(ImageRenderTarget {
            handle: image_handle.clone(),
            scale_factor: 1.0,
        }),
        Pathtracer::default(),
        Msaa::Off,
        CameraMainTextureUsages(
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC
                | TextureUsages::STORAGE_BINDING,
        ),
        cam_transform,
        cam_projection,
    ));

    // Insert headless render config
    commands.insert_resource(headless::HeadlessRenderConfig {
        image_handle,
        output_path: config.output.clone(),
        width: config.sensor.width,
        height: config.sensor.height,
        samples: config.sensor.samples,
    });
}

/// Tag any entity that has Mesh3d but not RaytracingMesh3d.
/// This catches meshes spawned by Bevy's SceneRoot instantiation for GLB files.
/// Also fixes mesh attributes to be Solari-compatible (tangents, UVs, U32 indices).
fn add_raytracing_to_glb_meshes(
    mut commands: Commands,
    query: Query<(Entity, &Mesh3d), Without<RaytracingMesh3d>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut tagged: ResMut<GlbMeshTagged>,
) {
    for (entity, mesh3d) in &query {
        if let Some(mesh) = meshes.get_mut(&mesh3d.0) {
            ensure_solari_compatible(mesh);
        }
        commands
            .entity(entity)
            .insert(RaytracingMesh3d(mesh3d.0.clone()));
        tagged.0 = true;
    }
}

/// Ensure a mesh has all vertex attributes required by Solari's pathtracer.
fn ensure_solari_compatible(mesh: &mut Mesh) {
    // Convert U16 indices to U32
    if let Some(indices) = mesh.indices() {
        if matches!(indices, Indices::U16(_)) {
            let u32_indices: Vec<u32> = indices.iter().map(|i| i as u32).collect();
            mesh.insert_indices(Indices::U32(u32_indices));
        }
    }

    // Add dummy UV_0 if missing (required for tangent generation)
    if mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_none() {
        let vertex_count = mesh.count_vertices();
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; vertex_count]);
    }

    // Generate tangents if missing
    if mesh.attribute(Mesh::ATTRIBUTE_TANGENT).is_none() {
        if let Err(e) = mesh.generate_tangents() {
            warn!("Failed to generate tangents for GLB mesh: {e}");
        }
    }
}

fn check_glb_assets_loaded(
    asset_server: Res<AssetServer>,
    tracker: Res<GlbLoadTracker>,
    tagged: Res<GlbMeshTagged>,
    mut ready: ResMut<headless::GlbAssetsReady>,
) {
    if ready.0 {
        return;
    }

    if tracker.handles.is_empty() {
        ready.0 = true;
        return;
    }

    let all_loaded = tracker
        .handles
        .iter()
        .all(|h| asset_server.is_loaded_with_dependencies(h));

    if all_loaded && tagged.0 {
        println!("All GLB assets loaded and meshes tagged for raytracing");
        ready.0 = true;
    }
}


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
use bevy::camera::primitives::Aabb;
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

    /// Image width in pixels
    #[arg(long, default_value_t = 1920)]
    width: u32,

    /// Image height in pixels
    #[arg(long, default_value_t = 1080)]
    height: u32,

    /// Number of path tracing samples per pixel
    #[arg(long, default_value_t = 1)]
    samples: u32,

    /// Sensor parameter XML file
    #[arg(long)]
    sensor: Option<String>,
}

/// Resource holding the parsed GLIST scene and CLI config
#[derive(Resource)]
struct SceneConfig {
    glist: glist::GeometryList,
    output: String,
    width: u32,
    height: u32,
    samples: u32,
    sensor: Option<sensor::SensorConfig>,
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

    // Parse optional sensor file
    let sensor_config = if let Some(ref sensor_path) = cli.sensor {
        let sensor_xml = std::fs::read_to_string(sensor_path)
            .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", sensor_path, e))?;
        let sc = sensor::parse_sensor(&sensor_xml)?;
        println!(
            "Sensor: {}x{}, focal={:.1}mm, pitch={:.1}um, fov_y={:.2}deg",
            sc.width,
            sc.height,
            sc.focal_length_mm,
            sc.pixel_pitch_um,
            sc.fov_y_radians().to_degrees()
        );
        Some(sc)
    } else {
        None
    };

    // Sensor overrides CLI for width/height/samples
    let width = sensor_config.as_ref().map_or(cli.width, |s| s.width);
    let height = sensor_config.as_ref().map_or(cli.height, |s| s.height);
    let samples = sensor_config
        .as_ref()
        .and_then(|s| s.samples)
        .unwrap_or(cli.samples);

    let has_sensor = sensor_config.is_some();

    let config = SceneConfig {
        glist: glist_scene,
        output: cli.output,
        width,
        height,
        samples,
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
        .insert_resource(CameraRepositioned(has_sensor))
        .insert_resource(headless::GlbAssetsReady(false))
        .insert_resource(ClearColor(Color::srgb(0.1, 0.1, 0.15)))
        .add_systems(Startup, setup_scene)
        .add_systems(
            Update,
            (
                add_raytracing_to_glb_meshes,
                check_glb_assets_loaded,
                reposition_camera,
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
        headless::create_render_target_image(config.width, config.height, &mut images);

    // Build scene geometry, lights; get camera positioning info
    let scene_info = scene::build_scene(
        &config.glist,
        &mut commands,
        &mut meshes,
        &mut materials,
        &asset_server,
    );

    // Track pending GLB asset handles
    glb_tracker.handles = scene_info.pending_assets;

    // Determine camera transform and optional projection from sensor config
    let (cam_transform, cam_projection) = if let Some(ref sensor) = config.sensor {
        let transform = sensor.to_camera_transform();
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: sensor.fov_y_radians(),
            aspect_ratio: sensor.aspect_ratio(),
            ..default()
        });
        (transform, Some(projection))
    } else {
        let transform = Transform::from_translation(scene_info.camera_pos)
            .looking_at(scene_info.camera_target, Vec3::Y);
        (transform, None)
    };

    // Spawn camera with pathtracer and render target
    // Pathtracer requires Hdr automatically via #[require(Hdr)]
    let mut cam = commands.spawn((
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
    ));
    if let Some(projection) = cam_projection {
        cam.insert(projection);
    }

    // Insert headless render config
    commands.insert_resource(headless::HeadlessRenderConfig {
        image_handle,
        output_path: config.output.clone(),
        width: config.width,
        height: config.height,
        samples: config.samples,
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

/// Tracks whether the camera has been repositioned based on actual mesh AABBs.
#[derive(Resource)]
pub struct CameraRepositioned(pub bool);

/// Reposition camera after GLB meshes are loaded, using actual mesh AABBs
/// to compute world-space bounds instead of relying on the fixed estimate.
fn reposition_camera(
    ready: Res<headless::GlbAssetsReady>,
    mut repositioned: ResMut<CameraRepositioned>,
    aabb_query: Query<(&Aabb, &GlobalTransform), (With<Mesh3d>, Without<scene::GroundPlaneMarker>)>,
    mut camera_query: Query<&mut Transform, With<Camera3d>>,
) {
    if repositioned.0 || !ready.0 {
        return;
    }

    let mut min = Vec3::splat(f32::MAX);
    let mut max = Vec3::splat(f32::MIN);
    let mut found = false;

    for (aabb, global_transform) in &aabb_query {
        let world_center = global_transform.transform_point(Vec3::from(aabb.center));
        let half = aabb.half_extents;
        // Approximate world-space extents using scale
        let scale = global_transform.compute_transform().scale;
        let world_half = Vec3::new(half.x * scale.x, half.y * scale.y, half.z * scale.z);
        min = min.min(world_center - world_half);
        max = max.max(world_center + world_half);
        found = true;
    }

    if !found {
        repositioned.0 = true;
        return;
    }

    let center = (min + max) * 0.5;
    let extent = (max - min).length().max(5.0);
    let camera_offset = Vec3::new(0.7, 0.5, 0.7).normalize() * extent * 1.2;
    let camera_pos = center + camera_offset;

    if let Ok(mut cam_transform) = camera_query.single_mut() {
        *cam_transform = Transform::from_translation(camera_pos).looking_at(center, Vec3::Y);
        println!(
            "Camera repositioned to {:?}, looking at {:?} (extent: {:.1})",
            camera_pos, center, extent
        );
    }
    repositioned.0 = true;
}

mod glist;
mod headless;
mod keyframe;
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

use crate::headless::{AnimationState, RenderPhase};
use crate::keyframe::interpolate_instance_keyframes;
use crate::scene::{DynamicInstanceMarker, DynamicLightMarker, MainCamera};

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

/// Resource holding parsed data for runtime keyframe queries.
#[derive(Resource)]
struct AnimationData {
    glist: glist::GeometryList,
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

    let total_frames = sensor_config.total_frames();
    if sensor_config.is_animated() {
        println!(
            "Animation: {} fps, time {:.2}-{:.2}s, {} output frames",
            sensor_config.framerate.unwrap_or(1.0),
            sensor_config.time_range.map(|r| r.0).unwrap_or(0.0),
            sensor_config.time_range.map(|r| r.1).unwrap_or(0.0),
            total_frames
        );
    }

    // Parse a second copy for AnimationData (runtime queries)
    let glist_scene_2 = glist::parse_glist(&xml)?;
    let sensor_config_2 = sensor::parse_sensor(&sensor_xml)?;

    let config = SceneConfig {
        glist: glist_scene,
        output: cli.output,
        sensor: sensor_config,
    };

    let anim_data = AnimationData {
        glist: glist_scene_2,
        sensor: sensor_config_2,
    };

    let anim_state = AnimationState::new(total_frames);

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
        .insert_resource(anim_data)
        .insert_resource(anim_state)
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
                update_animated_transforms,
                headless::advance_animation_state,
                headless::check_accumulation,
                headless::receive_and_save_frame,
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
        MainCamera,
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

/// Update camera, object, and light transforms based on current animation frame.
/// Runs during SetupFrame phase.
fn update_animated_transforms(
    mut anim_state: ResMut<AnimationState>,
    anim_data: Res<AnimationData>,
    mut camera_query: Query<&mut Transform, With<MainCamera>>,
    mut dynamic_instances: Query<(&DynamicInstanceMarker, &mut Transform), Without<MainCamera>>,
    mut dynamic_lights: Query<
        (&DynamicLightMarker, &mut Transform),
        (Without<MainCamera>, Without<DynamicInstanceMarker>),
    >,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if anim_state.phase != RenderPhase::SetupFrame {
        return;
    }
    if anim_state.setup_done {
        return;
    }

    let t = anim_data
        .sensor
        .time_for_frame(anim_state.current_output_frame);

    println!(
        "Setting up frame {}/{} at t={:.4}s",
        anim_state.current_output_frame + 1,
        anim_state.total_output_frames,
        t
    );

    // Update camera
    // Note: Do NOT manually set pathtracer.reset = true here.
    // Bevy Solari's extract_pathtracer system auto-detects GlobalTransform
    // changes and sets reset accordingly. Manually setting reset = true would
    // persist in the main world forever (the extract clones, never clears it),
    // causing the pathtracer to reset accumulation every frame (1 spp = grainy).
    if let Ok(mut cam_transform) = camera_query.single_mut() {
        let new_transform = anim_data.sensor.camera_transform_at(t);
        *cam_transform = new_transform;
    }

    // Update dynamic object instances
    for (marker, mut transform) in &mut dynamic_instances {
        if let Some(obj) = anim_data.glist.objects.get(marker.object_index) {
            if let Some(di) = obj.dynamic_instances.get(marker.dynamic_instance_index) {
                let (translation, rotation, scale) =
                    interpolate_instance_keyframes(&di.keyframes, t);

                // Get base transform from shape
                let base_transform = get_base_transform_for_object(obj);

                let instance_transform = scene::compute_dynamic_instance_transform(
                    translation,
                    rotation.as_ref(),
                    scale,
                );
                *transform = instance_transform * base_transform;
            }
        }
    }

    // Update dynamic lights
    for (marker, mut transform) in &mut dynamic_lights {
        if let Some(light_def) = anim_data.glist.lights.get(marker.light_index) {
            if !light_def.keyframes.is_empty() {
                let interpolated =
                    keyframe::interpolate_light_keyframes(&light_def.keyframes, t);

                if let Some(pos) = interpolated.position {
                    transform.translation = scene::zup_to_yup(pos);
                }

                // Update direction (for sun/directional and spot lights)
                if let Some(dir) = interpolated.direction {
                    let dir_yup = scene::zup_to_yup(dir).normalize_or_zero();
                    if dir_yup.length_squared() > 0.0 {
                        transform.rotation =
                            Transform::IDENTITY.looking_to(dir_yup, Vec3::Y).rotation;
                    }
                }

                // Update emissive material intensity/color
                if interpolated.intensity.is_some() || interpolated.color.is_some() {
                    if let Some(mat) = marker.material_handle.as_ref().and_then(|h| materials.get_mut(h)) {
                        let base_color = match &light_def.kind {
                            glist::LightKind::Point { color, .. }
                            | glist::LightKind::Spot { color, .. }
                            | glist::LightKind::Area { color, .. } => color.clone(),
                            _ => glist::ColorRgb::default(),
                        };
                        let base_intensity = match &light_def.kind {
                            glist::LightKind::Point { intensity, .. }
                            | glist::LightKind::Spot { intensity, .. }
                            | glist::LightKind::Area { intensity, .. } => *intensity,
                            _ => 1.0,
                        };

                        let color = interpolated.color.unwrap_or(base_color);
                        let intensity = interpolated.intensity.unwrap_or(base_intensity);
                        mat.emissive = LinearRgba::new(
                            color.r * intensity,
                            color.g * intensity,
                            color.b * intensity,
                            1.0,
                        );
                    }
                }
            }
        }
    }

    anim_state.setup_done = true;
}

/// Get the base transform for an object's shape (for dynamic instances).
fn get_base_transform_for_object(obj: &glist::Object) -> Transform {
    match &obj.base_geometry {
        glist::Shape::Glb { .. } => Transform::IDENTITY,
        _ => {
            // We can't easily recompute the mesh-based transform without mesh assets.
            // For primitives, the base transform encodes the shape's position/orientation.
            // Dynamic instances should specify full translations, so IDENTITY is reasonable.
            Transform::IDENTITY
        }
    }
}

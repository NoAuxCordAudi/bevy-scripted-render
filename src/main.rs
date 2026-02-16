mod glist;
mod headless;
mod scene;

use anyhow::Result;
use bevy::app::ScheduleRunnerPlugin;
use bevy::asset::UntypedHandle;
use bevy::prelude::*;
use bevy::render::camera::RenderTarget;
use bevy::winit::WinitPlugin;
use bevy::window::{ExitCondition, WindowPlugin};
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
}

/// Resource holding the parsed GLIST scene and CLI config
#[derive(Resource)]
struct SceneConfig {
    glist: glist::GeometryList,
    output: String,
    width: u32,
    height: u32,
}

#[derive(Resource, Default)]
struct GlbLoadTracker {
    handles: Vec<UntypedHandle>,
}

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
        "Parsed {} objects from {}",
        glist_scene.objects.len(),
        cli.input
    );

    let config = SceneConfig {
        glist: glist_scene,
        output: cli.output,
        width: cli.width,
        height: cli.height,
    };

    let asset_dir_str = asset_dir.to_string_lossy().to_string();

    App::new()
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    close_when_requested: false,
                })
                .set(ImagePlugin::default_nearest())
                .set(AssetPlugin {
                    file_path: asset_dir_str,
                    ..default()
                })
                .disable::<WinitPlugin>(),
        )
        .add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(
            1.0 / 60.0,
        )))
        .add_plugins(headless::HeadlessCapturePlugin)
        .insert_resource(config)
        .insert_resource(GlbLoadTracker::default())
        .insert_resource(headless::GlbAssetsReady(false))
        .insert_resource(ClearColor(Color::srgb(0.1, 0.1, 0.15)))
        .add_systems(Startup, setup_scene)
        .add_systems(Update, check_glb_assets_loaded)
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

    // Spawn camera with render target
    commands.spawn((
        Camera3d::default(),
        Camera {
            target: RenderTarget::Image(image_handle.clone()),
            ..default()
        },
        Transform::from_translation(scene_info.camera_pos)
            .looking_at(scene_info.camera_target, Vec3::Y),
    ));

    // Insert headless render config
    commands.insert_resource(headless::HeadlessRenderConfig {
        image_handle,
        output_path: config.output.clone(),
        width: config.width,
        height: config.height,
    });
}

fn check_glb_assets_loaded(
    asset_server: Res<AssetServer>,
    tracker: Res<GlbLoadTracker>,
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

    if all_loaded {
        println!("All GLB assets loaded");
        ready.0 = true;
    }
}

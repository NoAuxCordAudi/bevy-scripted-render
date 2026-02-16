mod glist;
mod headless;
mod scene;

use anyhow::Result;
use bevy::app::ScheduleRunnerPlugin;
use bevy::prelude::*;
use bevy::render::camera::RenderTarget;
use bevy::winit::WinitPlugin;
use bevy::window::{ExitCondition, WindowPlugin};
use clap::Parser;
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

fn main() -> Result<()> {
    let cli = Cli::parse();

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

    App::new()
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    close_when_requested: false,
                })
                .set(ImagePlugin::default_nearest())
                .disable::<WinitPlugin>(),
        )
        .add_plugins(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(
            1.0 / 60.0,
        )))
        .add_plugins(headless::HeadlessCapturePlugin)
        .insert_resource(config)
        .insert_resource(ClearColor(Color::srgb(0.1, 0.1, 0.15)))
        .add_systems(Startup, setup_scene)
        .run();

    Ok(())
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    config: Res<SceneConfig>,
) {
    // Create render target image
    let image_handle =
        headless::create_render_target_image(config.width, config.height, &mut images);

    // Build scene geometry, lights; get camera positioning info
    let scene_info =
        scene::build_scene(&config.glist, &mut commands, &mut meshes, &mut materials);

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

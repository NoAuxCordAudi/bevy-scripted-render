use bevy::asset::UntypedHandle;
use bevy::prelude::*;
use bevy::scene::SceneRoot;
use bevy::solari::prelude::RaytracingMesh3d;

use crate::glist::{ColorRgb, GeometryList, LightDef, LightKind, RotationSpec, Shape, StaticInstance};

/// Marker component for ground plane entities (excluded from camera framing)
#[derive(Component)]
pub struct GroundPlaneMarker;

/// Color palette for material IDs
const PALETTE: &[Color] = &[
    Color::srgb(0.5, 0.5, 0.5), // 0: gray (ground)
    Color::srgb(0.8, 0.2, 0.2), // 1: red
    Color::srgb(0.2, 0.6, 0.8), // 2: blue
    Color::srgb(0.2, 0.8, 0.2), // 3: green
    Color::srgb(0.9, 0.9, 0.2), // 4: yellow
    Color::srgb(0.8, 0.4, 0.0), // 5: orange
    Color::srgb(0.6, 0.2, 0.8), // 6: purple
    Color::srgb(0.0, 0.8, 0.6), // 7: teal
    Color::srgb(0.9, 0.5, 0.7), // 8: pink
    Color::srgb(0.4, 0.3, 0.2), // 9: brown
];

fn color_for_matid(matid: u32) -> Color {
    PALETTE[(matid as usize) % PALETTE.len()]
}

/// Convert a GLIST Z-up point (x, y, z) to Bevy Y-up (x, z, -y)
pub fn zup_to_yup(p: [f32; 3]) -> Vec3 {
    Vec3::new(p[0], p[2], -p[1])
}

/// Camera positioning info returned by build_scene
pub struct SceneInfo {
    pub camera_pos: Vec3,
    pub camera_target: Vec3,
    pub pending_assets: Vec<UntypedHandle>,
}

/// Build the scene from parsed GLIST data. Returns camera positioning info.
/// The caller is responsible for spawning the camera (to set render target).
pub fn build_scene(
    glist: &GeometryList,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    asset_server: &Res<AssetServer>,
) -> SceneInfo {
    let mut min_bounds = Vec3::splat(f32::MAX);
    let mut max_bounds = Vec3::splat(f32::MIN);
    let mut has_objects = false;
    let mut pending_assets: Vec<UntypedHandle> = Vec::new();

    for obj in &glist.objects {
        if !obj.enabled {
            continue;
        }

        match &obj.base_geometry {
            Shape::Glb { path } => {
                let scene_handle: Handle<Scene> =
                    asset_server.load(GltfAssetLabel::Scene(0).from_asset(path.clone()));
                pending_assets.push(scene_handle.clone().untyped());

                for instance in &obj.instances {
                    let instance_transform = compute_instance_transform(instance);

                    let pos = instance_transform.translation;
                    min_bounds = min_bounds.min(pos - Vec3::splat(5.0));
                    max_bounds = max_bounds.max(pos + Vec3::splat(5.0));
                    has_objects = true;

                    commands.spawn((
                        SceneRoot(scene_handle.clone()),
                        instance_transform,
                    ));
                }
            }
            _ => {
                let matid = shape_matid(&obj.base_geometry);
                let color = color_for_matid(matid);
                let material = materials.add(StandardMaterial {
                    base_color: color,
                    perceptual_roughness: 0.6,
                    ..default()
                });

                let is_ground = matches!(&obj.base_geometry, Shape::GroundPlane { .. });

                for instance in &obj.instances {
                    let (mesh, base_transform) = shape_to_mesh(&obj.base_geometry, meshes);
                    let instance_transform = compute_instance_transform(instance);
                    let final_transform = instance_transform * base_transform;

                    let pos = final_transform.translation;
                    min_bounds = min_bounds.min(pos - Vec3::splat(2.0));
                    max_bounds = max_bounds.max(pos + Vec3::splat(2.0));
                    has_objects = true;

                    let mut entity = commands.spawn((
                        Mesh3d(mesh.clone()),
                        RaytracingMesh3d(mesh),
                        MeshMaterial3d(material.clone()),
                        final_transform,
                    ));
                    if is_ground {
                        entity.insert(GroundPlaneMarker);
                    }
                }
            }
        }
    }

    // Default bounds if no objects
    if !has_objects {
        min_bounds = Vec3::splat(-5.0);
        max_bounds = Vec3::splat(5.0);
    }

    // Auto-position camera
    let center = (min_bounds + max_bounds) * 0.5;
    let extent = (max_bounds - min_bounds).length().max(5.0);
    let camera_offset = Vec3::new(0.7, 0.5, 0.7).normalize() * extent * 1.5;
    let camera_pos = center + camera_offset;

    // Lights: use GLIST-defined lights if any enabled, otherwise hardcoded defaults
    let has_enabled_lights = glist.lights.iter().any(|l| l.enabled);
    if has_enabled_lights {
        for light_def in &glist.lights {
            if light_def.enabled {
                spawn_light(light_def, commands);
            }
        }
    } else {
        // Hardcoded defaults (backward compatibility)
        commands.spawn((
            DirectionalLight {
                illuminance: 10000.0,
                shadows_enabled: true,
                ..default()
            },
            Transform::from_rotation(Quat::from_euler(
                EulerRot::XYZ,
                -std::f32::consts::FRAC_PI_4,
                std::f32::consts::FRAC_PI_4,
                0.0,
            )),
        ));
        commands.insert_resource(GlobalAmbientLight {
            color: Color::WHITE,
            brightness: 300.0,
            affects_lightmapped_meshes: true,
        });
    }

    SceneInfo {
        camera_pos,
        camera_target: center,
        pending_assets,
    }
}

fn shape_matid(shape: &Shape) -> u32 {
    match shape {
        Shape::Box { matid, .. }
        | Shape::Sphere { matid, .. }
        | Shape::Cylinder { matid, .. }
        | Shape::Disk { matid, .. }
        | Shape::GroundPlane { matid, .. } => *matid,
        Shape::Glb { .. } => 0,
    }
}

/// Create a mesh with generated tangents (required by Solari pathtracer)
fn mesh_with_tangents(mesh: Mesh) -> Mesh {
    mesh.with_generated_tangents().unwrap_or_else(|e| {
        warn!("Failed to generate tangents: {e}. Using mesh without tangents.");
        // Return original by reconstructing -- with_generated_tangents consumed it,
        // so we can't recover. This path shouldn't be hit for standard primitives.
        panic!("Tangent generation failed for primitive mesh: {e}");
    })
}

fn shape_to_mesh(shape: &Shape, meshes: &mut ResMut<Assets<Mesh>>) -> (Handle<Mesh>, Transform) {
    match shape {
        Shape::Box { lower, upper, .. } => {
            let lower_v = zup_to_yup(*lower);
            let upper_v = zup_to_yup(*upper);
            let min = lower_v.min(upper_v);
            let max = lower_v.max(upper_v);
            let size = max - min;
            let center = (min + max) * 0.5;
            let mesh = meshes.add(mesh_with_tangents(Cuboid::new(size.x, size.y, size.z).into()));
            (mesh, Transform::from_translation(center))
        }
        Shape::Sphere {
            center, radius, ..
        } => {
            let center_v = zup_to_yup(*center);
            let mesh = meshes.add(mesh_with_tangents(Sphere::new(*radius).into()));
            (mesh, Transform::from_translation(center_v))
        }
        Shape::Cylinder {
            point_a,
            point_b,
            radius,
            ..
        } => {
            let a = zup_to_yup(*point_a);
            let b = zup_to_yup(*point_b);
            let height = (b - a).length();
            let midpoint = (a + b) * 0.5;
            let mesh = meshes.add(mesh_with_tangents(Cylinder::new(*radius, height).into()));

            // Bevy cylinder is along Y-axis by default
            let direction = (b - a).normalize_or_zero();
            let rotation = if direction.length_squared() > 0.0 {
                Quat::from_rotation_arc(Vec3::Y, direction)
            } else {
                Quat::IDENTITY
            };

            (
                mesh,
                Transform::from_translation(midpoint).with_rotation(rotation),
            )
        }
        Shape::Disk {
            center,
            normal,
            radius,
            ..
        } => {
            let center_v = zup_to_yup(*center);
            let normal_v = zup_to_yup(*normal).normalize_or_zero();
            let mesh = meshes.add(mesh_with_tangents(Circle::new(*radius).into()));

            let rotation = if normal_v.length_squared() > 0.0 {
                Quat::from_rotation_arc(Vec3::Z, normal_v)
            } else {
                Quat::IDENTITY
            };

            (
                mesh,
                Transform::from_translation(center_v).with_rotation(rotation),
            )
        }
        Shape::GroundPlane { anchor, .. } => {
            let anchor_v = zup_to_yup(*anchor);
            let mesh = meshes.add(mesh_with_tangents(
                Plane3d::default().mesh().size(200.0, 200.0).build(),
            ));
            (mesh, Transform::from_translation(anchor_v))
        }
        Shape::Glb { .. } => unreachable!("GLB shapes are handled separately"),
    }
}

fn compute_instance_transform(inst: &StaticInstance) -> Transform {
    if let Some(ref m) = inst.matrix {
        // GLIST matrix is row-major; convert to column-major for Bevy's Mat4
        let row_major = *m;
        #[rustfmt::skip]
        let mat = Mat4::from_cols_array(&[
            row_major[0], row_major[4], row_major[8],  row_major[12],
            row_major[1], row_major[5], row_major[9],  row_major[13],
            row_major[2], row_major[6], row_major[10], row_major[14],
            row_major[3], row_major[7], row_major[11], row_major[15],
        ]);

        // Z-up to Y-up rotation matrix
        #[rustfmt::skip]
        let zup_to_yup_mat = Mat4::from_cols_array(&[
            1.0,  0.0, 0.0, 0.0,
            0.0,  0.0, 1.0, 0.0,
            0.0, -1.0, 0.0, 0.0,
            0.0,  0.0, 0.0, 1.0,
        ]);

        let converted = zup_to_yup_mat * mat * zup_to_yup_mat.inverse();
        Transform::from_matrix(converted)
    } else {
        let mut transform = Transform::IDENTITY;

        if let Some(s) = inst.scale {
            transform.scale = Vec3::new(s[0], s[2], s[1]); // swap Y/Z
        }

        if let Some(ref rot) = inst.rotation {
            transform.rotation = convert_rotation_angles(rot);
        }

        if let Some(t) = inst.translation {
            transform.translation = zup_to_yup(t);
        }

        transform
    }
}

fn convert_rotation_angles(rot: &RotationSpec) -> Quat {
    let mut angles = rot.angles;
    if rot.degrees {
        angles[0] = angles[0].to_radians();
        angles[1] = angles[1].to_radians();
        angles[2] = angles[2].to_radians();
    }

    // Convert from Z-up rotation to Y-up: swap Y and Z angles, negate new Z
    let (rx, ry, rz) = (angles[0], angles[2], -angles[1]);

    let euler_rot = match rot.order.to_lowercase().as_str() {
        "xyz" => EulerRot::XYZ,
        "xzy" => EulerRot::XZY,
        "yxz" => EulerRot::YXZ,
        "yzx" => EulerRot::YZX,
        "zxy" => EulerRot::ZXY,
        "zyx" => EulerRot::ZYX,
        _ => EulerRot::XYZ,
    };

    Quat::from_euler(euler_rot, rx, ry, rz)
}

fn color_from_rgb(c: &ColorRgb) -> Color {
    Color::srgb(c.r, c.g, c.b)
}

fn spawn_light(light_def: &LightDef, commands: &mut Commands) {
    match &light_def.kind {
        LightKind::Sun { direction, illuminance, color, shadows } => {
            let dir_yup = zup_to_yup(*direction).normalize_or_zero();
            let transform = Transform::IDENTITY.looking_to(dir_yup, Vec3::Y);
            commands.spawn((
                DirectionalLight {
                    illuminance: *illuminance,
                    color: color_from_rgb(color),
                    shadows_enabled: *shadows,
                    ..default()
                },
                transform,
            ));
        }
        LightKind::Point { position, intensity, color, range, radius, shadows } => {
            let pos_yup = zup_to_yup(*position);
            commands.spawn((
                PointLight {
                    intensity: *intensity,
                    color: color_from_rgb(color),
                    range: *range,
                    radius: *radius,
                    shadows_enabled: *shadows,
                    ..default()
                },
                Transform::from_translation(pos_yup),
            ));
        }
        LightKind::Spot {
            position, direction, intensity, color,
            range, radius, inner_angle_deg, outer_angle_deg, shadows,
        } => {
            let pos_yup = zup_to_yup(*position);
            let dir_yup = zup_to_yup(*direction).normalize_or_zero();
            let transform = Transform::from_translation(pos_yup).looking_to(dir_yup, Vec3::Y);
            commands.spawn((
                SpotLight {
                    intensity: *intensity,
                    color: color_from_rgb(color),
                    range: *range,
                    radius: *radius,
                    inner_angle: inner_angle_deg.to_radians(),
                    outer_angle: outer_angle_deg.to_radians(),
                    shadows_enabled: *shadows,
                    ..default()
                },
                transform,
            ));
        }
        LightKind::Ambient { color, brightness } => {
            commands.insert_resource(GlobalAmbientLight {
                color: color_from_rgb(color),
                brightness: *brightness,
                affects_lightmapped_meshes: true,
            });
        }
    }
}

use bevy::asset::UntypedHandle;
use bevy::prelude::*;
use bevy::scene::SceneRoot;
use bevy::solari::prelude::RaytracingMesh3d;

use crate::glist::{AreaShape, ColorRgb, GeometryList, LightDef, LightKind, RotationSpec, Shape, StaticInstance};

/// Marker component for ground plane entities (excluded from camera framing)
#[derive(Component)]
pub struct GroundPlaneMarker;

/// Marker component for the main camera entity.
#[derive(Component)]
pub struct MainCamera;

/// Marker component for dynamic (animated) object instances.
#[derive(Component)]
pub struct DynamicInstanceMarker {
    pub object_index: usize,
    pub dynamic_instance_index: usize,
}

/// Marker component for dynamic (animated) lights.
#[derive(Component)]
pub struct DynamicLightMarker {
    pub light_index: usize,
    pub material_handle: Option<Handle<StandardMaterial>>,
}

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

/// Convert a RotationSpec to a quaternion (public for use in keyframe interpolation).
pub fn convert_rotation_to_quat(rot: &RotationSpec) -> Quat {
    convert_rotation_angles(rot)
}

/// Info returned by build_scene
pub struct SceneInfo {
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
    let mut pending_assets: Vec<UntypedHandle> = Vec::new();

    for (obj_idx, obj) in glist.objects.iter().enumerate() {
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
                    commands.spawn((
                        SceneRoot(scene_handle.clone()),
                        instance_transform,
                    ));
                }

                // Dynamic instances for GLB
                for (di_idx, _di) in obj.dynamic_instances.iter().enumerate() {
                    let instance_transform = Transform::IDENTITY;
                    commands.spawn((
                        SceneRoot(scene_handle.clone()),
                        instance_transform,
                        DynamicInstanceMarker {
                            object_index: obj_idx,
                            dynamic_instance_index: di_idx,
                        },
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

                // Dynamic instances for primitive shapes
                for (di_idx, _di) in obj.dynamic_instances.iter().enumerate() {
                    let (mesh, base_transform) = shape_to_mesh(&obj.base_geometry, meshes);
                    // Start at identity, will be updated each frame
                    let final_transform = base_transform;

                    let mut entity = commands.spawn((
                        Mesh3d(mesh.clone()),
                        RaytracingMesh3d(mesh),
                        MeshMaterial3d(material.clone()),
                        final_transform,
                        DynamicInstanceMarker {
                            object_index: obj_idx,
                            dynamic_instance_index: di_idx,
                        },
                    ));
                    if is_ground {
                        entity.insert(GroundPlaneMarker);
                    }
                }
            }
        }
    }

    // Lights: use GLIST-defined lights if any enabled, otherwise hardcoded defaults
    let has_enabled_lights = glist.lights.iter().any(|l| l.enabled);
    if has_enabled_lights {
        for (light_idx, light_def) in glist.lights.iter().enumerate() {
            if light_def.enabled {
                spawn_light(light_def, light_idx, commands, meshes, materials);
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
    }

    SceneInfo {
        pending_assets,
    }
}

/// Compute the instance transform from an interpolated dynamic keyframe.
/// Uses Z-up to Y-up conversion like static instances.
pub fn compute_dynamic_instance_transform(
    translation: Option<[f32; 3]>,
    rotation: Option<&RotationSpec>,
    scale: Option<[f32; 3]>,
) -> Transform {
    let mut transform = Transform::IDENTITY;

    if let Some(s) = scale {
        transform.scale = Vec3::new(s[0], s[2], s[1]); // swap Y/Z
    }

    if let Some(rot) = rotation {
        transform.rotation = convert_rotation_angles(rot);
    }

    if let Some(t) = translation {
        transform.translation = zup_to_yup(t);
    }

    transform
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

pub fn shape_to_mesh(shape: &Shape, meshes: &mut ResMut<Assets<Mesh>>) -> (Handle<Mesh>, Transform) {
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

pub fn emissive_light_material(
    color: &ColorRgb,
    intensity: f32,
    materials: &mut ResMut<Assets<StandardMaterial>>,
) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial {
        emissive: LinearRgba::new(color.r * intensity, color.g * intensity, color.b * intensity, 1.0),
        base_color: Color::BLACK,
        ..default()
    })
}

fn spawn_light(
    light_def: &LightDef,
    light_index: usize,
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
) {
    let has_keyframes = !light_def.keyframes.is_empty();

    match &light_def.kind {
        LightKind::Sun { direction, illuminance, color, shadows } => {
            let dir_yup = zup_to_yup(*direction).normalize_or_zero();
            let transform = Transform::IDENTITY.looking_to(dir_yup, Vec3::Y);
            let mut entity = commands.spawn((
                DirectionalLight {
                    illuminance: *illuminance,
                    color: color_from_rgb(color),
                    shadows_enabled: *shadows,
                    ..default()
                },
                transform,
            ));
            if has_keyframes {
                entity.insert(DynamicLightMarker {
                    light_index,
                    material_handle: None,
                });
            }
        }
        LightKind::Point { position, intensity, color, radius, .. } => {
            let pos_yup = zup_to_yup(*position);
            let r = radius.max(0.1);
            let mesh = meshes.add(mesh_with_tangents(Sphere::new(r).into()));
            let material = emissive_light_material(color, *intensity, materials);
            let mut entity = commands.spawn((
                Mesh3d(mesh.clone()),
                RaytracingMesh3d(mesh),
                MeshMaterial3d(material.clone()),
                Transform::from_translation(pos_yup),
            ));
            if has_keyframes {
                entity.insert(DynamicLightMarker {
                    light_index,
                    material_handle: Some(material),
                });
            }
        }
        LightKind::Spot {
            position, direction, intensity, color, radius, ..
        } => {
            let pos_yup = zup_to_yup(*position);
            let dir_yup = zup_to_yup(*direction).normalize_or_zero();
            let r = radius.max(0.1);
            let mesh = meshes.add(mesh_with_tangents(Circle::new(r).into()));
            let material = emissive_light_material(color, *intensity, materials);
            let rotation = if dir_yup.length_squared() > 0.0 {
                Quat::from_rotation_arc(Vec3::Z, dir_yup)
            } else {
                Quat::IDENTITY
            };
            let mut entity = commands.spawn((
                Mesh3d(mesh.clone()),
                RaytracingMesh3d(mesh),
                MeshMaterial3d(material.clone()),
                Transform::from_translation(pos_yup).with_rotation(rotation),
            ));
            if has_keyframes {
                entity.insert(DynamicLightMarker {
                    light_index,
                    material_handle: Some(material),
                });
            }
        }
        LightKind::Ambient { .. } => {
            warn!("Ambient light ignored: not supported by Solari pathtracer. Use directional or emissive area lights.");
        }
        LightKind::Area { shape, position, direction, intensity, color } => {
            let pos_yup = zup_to_yup(*position);
            let dir_yup = zup_to_yup(*direction).normalize_or_zero();
            let material = emissive_light_material(color, *intensity, materials);

            match shape {
                AreaShape::Sphere { radius } => {
                    let r = radius.max(0.1);
                    let mesh = meshes.add(mesh_with_tangents(Sphere::new(r).into()));
                    let mut entity = commands.spawn((
                        Mesh3d(mesh.clone()),
                        RaytracingMesh3d(mesh),
                        MeshMaterial3d(material.clone()),
                        Transform::from_translation(pos_yup),
                    ));
                    if has_keyframes {
                        entity.insert(DynamicLightMarker {
                            light_index,
                            material_handle: Some(material),
                        });
                    }
                }
                AreaShape::Disk { radius } => {
                    let r = radius.max(0.1);
                    let mesh = meshes.add(mesh_with_tangents(Circle::new(r).into()));
                    let rotation = if dir_yup.length_squared() > 0.0 {
                        Quat::from_rotation_arc(Vec3::Z, dir_yup)
                    } else {
                        Quat::IDENTITY
                    };
                    let mut entity = commands.spawn((
                        Mesh3d(mesh.clone()),
                        RaytracingMesh3d(mesh),
                        MeshMaterial3d(material.clone()),
                        Transform::from_translation(pos_yup).with_rotation(rotation),
                    ));
                    if has_keyframes {
                        entity.insert(DynamicLightMarker {
                            light_index,
                            material_handle: Some(material),
                        });
                    }
                }
                AreaShape::Rectangle { width, height } => {
                    let mesh = meshes.add(mesh_with_tangents(Rectangle::new(*width, *height).into()));
                    let rotation = if dir_yup.length_squared() > 0.0 {
                        Quat::from_rotation_arc(Vec3::Z, dir_yup)
                    } else {
                        Quat::IDENTITY
                    };
                    let mut entity = commands.spawn((
                        Mesh3d(mesh.clone()),
                        RaytracingMesh3d(mesh),
                        MeshMaterial3d(material.clone()),
                        Transform::from_translation(pos_yup).with_rotation(rotation),
                    ));
                    if has_keyframes {
                        entity.insert(DynamicLightMarker {
                            light_index,
                            material_handle: Some(material),
                        });
                    }
                }
            }
        }
    }
}

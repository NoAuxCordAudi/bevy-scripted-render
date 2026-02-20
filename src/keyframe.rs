use bevy::prelude::*;

use crate::scene::zup_to_yup;
use crate::sensor::AttitudeSpec;

/// Catmull-Rom spline interpolation for a scalar value.
/// Given four control points p0..p3 and parameter t in [0,1], returns the
/// interpolated value on the curve between p1 and p2.
fn catmull_rom_f32(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// Catmull-Rom spline interpolation for [f32; 3] vectors.
/// Given four control points p0..p3 and parameter t in [0,1], returns the
/// interpolated point on the curve between p1 and p2.
fn catmull_rom_f32x3(
    p0: &[f32; 3],
    p1: &[f32; 3],
    p2: &[f32; 3],
    p3: &[f32; 3],
    t: f32,
) -> [f32; 3] {
    [
        catmull_rom_f32(p0[0], p1[0], p2[0], p3[0], t),
        catmull_rom_f32(p0[1], p1[1], p2[1], p3[1], t),
        catmull_rom_f32(p0[2], p1[2], p2[2], p3[2], t),
    ]
}

/// A single keyframe with a time and a value.
#[derive(Debug, Clone)]
pub struct Keyframe<V> {
    pub t: f32,
    pub value: V,
}

/// A sorted collection of keyframes with interpolation support.
#[derive(Debug, Clone)]
pub struct KeyframeTrack<V> {
    pub keyframes: Vec<Keyframe<V>>,
}

impl<V> KeyframeTrack<V> {
    pub fn new(mut keyframes: Vec<Keyframe<V>>) -> Self {
        keyframes.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        Self { keyframes }
    }

    pub fn is_empty(&self) -> bool {
        self.keyframes.is_empty()
    }

    /// Find the segment containing time `t`. Returns (index_a, index_b, blend_factor).
    /// Clamps at endpoints.
    pub fn find_segment(&self, t: f32) -> (usize, usize, f32) {
        let len = self.keyframes.len();
        if len == 0 {
            return (0, 0, 0.0);
        }
        if len == 1 || t <= self.keyframes[0].t {
            return (0, 0, 0.0);
        }
        if t >= self.keyframes[len - 1].t {
            return (len - 1, len - 1, 0.0);
        }

        for i in 0..len - 1 {
            let t0 = self.keyframes[i].t;
            let t1 = self.keyframes[i + 1].t;
            if t >= t0 && t <= t1 {
                let duration = t1 - t0;
                let blend = if duration > 0.0 {
                    (t - t0) / duration
                } else {
                    0.0
                };
                return (i, i + 1, blend);
            }
        }

        (len - 1, len - 1, 0.0)
    }

    /// Find the segment plus its neighbors for 4-point interpolation.
    /// Returns (prev, a, b, next, blend) where prev and next are clamped
    /// (mirrored) at the track endpoints.
    pub fn find_segment_with_neighbors(&self, t: f32) -> (usize, usize, usize, usize, f32) {
        let (a, b, blend) = self.find_segment(t);
        let prev = if a > 0 { a - 1 } else { a };
        let last = if self.keyframes.is_empty() {
            0
        } else {
            self.keyframes.len() - 1
        };
        let next = if b < last { b + 1 } else { b };
        (prev, a, b, next, blend)
    }
}

impl<V: Lerp + Clone> KeyframeTrack<V> {
    /// Sample the track at time `t`, returning an interpolated value.
    pub fn sample(&self, t: f32) -> V {
        let (a, b, blend) = self.find_segment(t);
        if a == b {
            return self.keyframes[a].value.clone();
        }
        self.keyframes[a].value.lerp_to(&self.keyframes[b].value, blend)
    }
}

/// Trait for linear interpolation between values.
pub trait Lerp {
    fn lerp_to(&self, other: &Self, t: f32) -> Self;
}

impl Lerp for f32 {
    fn lerp_to(&self, other: &Self, t: f32) -> Self {
        self + (other - self) * t
    }
}

impl Lerp for [f32; 3] {
    fn lerp_to(&self, other: &Self, t: f32) -> Self {
        [
            self[0] + (other[0] - self[0]) * t,
            self[1] + (other[1] - self[1]) * t,
            self[2] + (other[2] - self[2]) * t,
        ]
    }
}

impl Lerp for Vec3 {
    fn lerp_to(&self, other: &Self, t: f32) -> Self {
        Vec3::lerp(*self, *other, t)
    }
}

impl Lerp for Quat {
    fn lerp_to(&self, other: &Self, t: f32) -> Self {
        self.slerp(*other, t)
    }
}

/// Camera keyframe value holding position and attitude at a point in time.
#[derive(Debug, Clone)]
pub struct CameraKeyframeValue {
    pub position: [f32; 3],
    pub attitude: AttitudeSpec,
}

impl Lerp for CameraKeyframeValue {
    fn lerp_to(&self, other: &Self, t: f32) -> Self {
        let position = self.position.lerp_to(&other.position, t);
        let attitude = interpolate_attitude(&self.attitude, &other.attitude, t);
        CameraKeyframeValue { position, attitude }
    }
}

impl KeyframeTrack<CameraKeyframeValue> {
    /// Sample the track at time `t` using Catmull-Rom spline interpolation
    /// for smooth C1 continuous motion through keyframe positions.
    /// Falls back to linear interpolation for ≤2 keyframes.
    pub fn sample_smooth(&self, t: f32) -> CameraKeyframeValue {
        if self.keyframes.len() <= 2 {
            return self.sample(t);
        }

        let (prev, a, b, next, blend) = self.find_segment_with_neighbors(t);
        if a == b {
            return self.keyframes[a].value.clone();
        }

        let kf = &self.keyframes;

        // Catmull-Rom on position
        let position = catmull_rom_f32x3(
            &kf[prev].value.position,
            &kf[a].value.position,
            &kf[b].value.position,
            &kf[next].value.position,
            blend,
        );

        // For LookAt attitude: Catmull-Rom on target and up vectors
        // For Euler/mixed: fall back to slerp (smooth enough for rotation)
        let attitude = match (&kf[a].value.attitude, &kf[b].value.attitude) {
            (
                AttitudeSpec::LookAt {
                    target: ta,
                    up: ua,
                },
                AttitudeSpec::LookAt {
                    target: tb,
                    up: ub,
                },
            ) => {
                let (tp, up_p) = match &kf[prev].value.attitude {
                    AttitudeSpec::LookAt { target, up } => (*target, *up),
                    _ => (*ta, *ua),
                };
                let (tn, up_n) = match &kf[next].value.attitude {
                    AttitudeSpec::LookAt { target, up } => (*target, *up),
                    _ => (*tb, *ub),
                };

                AttitudeSpec::LookAt {
                    target: catmull_rom_f32x3(&tp, ta, tb, &tn, blend),
                    up: catmull_rom_f32x3(&up_p, ua, ub, &up_n, blend),
                }
            }
            _ => interpolate_attitude(&kf[a].value.attitude, &kf[b].value.attitude, blend),
        };

        CameraKeyframeValue { position, attitude }
    }
}

impl CameraKeyframeValue {
    /// Convert this keyframe value to a Bevy Transform.
    pub fn to_transform(&self) -> Transform {
        let pos = zup_to_yup(self.position);
        match &self.attitude {
            AttitudeSpec::LookAt { target, up } => {
                let target_yup = zup_to_yup(*target);
                let up_yup = zup_to_yup(*up);
                Transform::from_translation(pos).looking_at(target_yup, up_yup)
            }
            AttitudeSpec::Euler {
                angles,
                degrees,
                order,
            } => {
                let mut a = *angles;
                if *degrees {
                    a[0] = a[0].to_radians();
                    a[1] = a[1].to_radians();
                    a[2] = a[2].to_radians();
                }
                let (rx, ry, rz) = (a[0], a[2], -a[1]);
                let euler_rot = match order.to_lowercase().as_str() {
                    "xyz" => EulerRot::XYZ,
                    "xzy" => EulerRot::XZY,
                    "yxz" => EulerRot::YXZ,
                    "yzx" => EulerRot::YZX,
                    "zxy" => EulerRot::ZXY,
                    "zyx" => EulerRot::ZYX,
                    _ => EulerRot::XYZ,
                };
                let rotation = Quat::from_euler(euler_rot, rx, ry, rz);
                Transform::from_translation(pos).with_rotation(rotation)
            }
        }
    }
}

/// Interpolate between two AttitudeSpecs.
/// For LookAt: lerp target and up vectors.
/// For Euler: convert to quaternions and slerp.
/// For mixed modes: convert both to transforms/quats and slerp.
fn interpolate_attitude(a: &AttitudeSpec, b: &AttitudeSpec, t: f32) -> AttitudeSpec {
    match (a, b) {
        (
            AttitudeSpec::LookAt {
                target: ta,
                up: ua,
            },
            AttitudeSpec::LookAt {
                target: tb,
                up: ub,
            },
        ) => AttitudeSpec::LookAt {
            target: ta.lerp_to(tb, t),
            up: ua.lerp_to(ub, t),
        },
        _ => {
            // Convert both to quaternions via transforms, slerp, store as euler
            let qa = attitude_to_quat(a);
            let qb = attitude_to_quat(b);
            let interpolated = qa.slerp(qb, t);
            let (rx, ry, rz) = interpolated.to_euler(EulerRot::XYZ);
            // Store in Y-up radians (already converted)
            AttitudeSpec::Euler {
                angles: [rx, ry, rz],
                degrees: false,
                order: "xyz".to_string(),
            }
        }
    }
}

/// Convert an AttitudeSpec to a quaternion (in Y-up space) for interpolation.
fn attitude_to_quat(att: &AttitudeSpec) -> Quat {
    match att {
        AttitudeSpec::LookAt { target, up } => {
            let target_yup = zup_to_yup(*target);
            let up_yup = zup_to_yup(*up);
            // Use a dummy position at origin just to get the rotation
            Transform::from_translation(Vec3::ZERO)
                .looking_at(target_yup, up_yup)
                .rotation
        }
        AttitudeSpec::Euler {
            angles,
            degrees,
            order,
        } => {
            let mut a = *angles;
            if *degrees {
                a[0] = a[0].to_radians();
                a[1] = a[1].to_radians();
                a[2] = a[2].to_radians();
            }
            let (rx, ry, rz) = (a[0], a[2], -a[1]);
            let euler_rot = match order.to_lowercase().as_str() {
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
    }
}

/// Keyframe for object dynamic instances — all fields optional (inherit from previous/default).
#[derive(Debug, Clone)]
pub struct InstanceKeyframeValue {
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<crate::glist::RotationSpec>,
    pub scale: Option<[f32; 3]>,
}

/// Interpolate instance keyframe values, filling in defaults where fields are None.
pub fn interpolate_instance_keyframes(
    keyframes: &[Keyframe<InstanceKeyframeValue>],
    t: f32,
) -> (Option<[f32; 3]>, Option<crate::glist::RotationSpec>, Option<[f32; 3]>) {
    if keyframes.is_empty() {
        return (None, None, None);
    }
    if keyframes.len() == 1 {
        let v = &keyframes[0].value;
        return (v.translation, v.rotation.clone(), v.scale);
    }

    let track = KeyframeTrack::new(keyframes.to_vec());
    let (prev, a_idx, b_idx, next, blend) = track.find_segment_with_neighbors(t);
    let kf = &track.keyframes;
    let a = &kf[a_idx].value;
    let b = &kf[b_idx].value;

    let translation = if a_idx == b_idx {
        a.translation
    } else {
        match (a.translation, b.translation) {
            (Some(ta), Some(tb)) => {
                let tp = kf[prev].value.translation.unwrap_or(ta);
                let tn = kf[next].value.translation.unwrap_or(tb);
                Some(catmull_rom_f32x3(&tp, &ta, &tb, &tn, blend))
            }
            (Some(ta), None) => Some(ta),
            (None, Some(tb)) => Some(tb),
            (None, None) => None,
        }
    };

    let scale = if a_idx == b_idx {
        a.scale
    } else {
        match (a.scale, b.scale) {
            (Some(sa), Some(sb)) => {
                let sp = kf[prev].value.scale.unwrap_or(sa);
                let sn = kf[next].value.scale.unwrap_or(sb);
                Some(catmull_rom_f32x3(&sp, &sa, &sb, &sn, blend))
            }
            (Some(sa), None) => Some(sa),
            (None, Some(sb)) => Some(sb),
            (None, None) => None,
        }
    };

    let rotation = if a_idx == b_idx {
        a.rotation.clone()
    } else {
        match (&a.rotation, &b.rotation) {
            (Some(ra), Some(rb)) => {
                let qa = crate::scene::convert_rotation_to_quat(ra);
                let qb = crate::scene::convert_rotation_to_quat(rb);
                let q = qa.slerp(qb, blend);
                let (rx, ry, rz) = q.to_euler(EulerRot::XYZ);
                Some(crate::glist::RotationSpec {
                    angles: [rx, ry, rz],
                    degrees: false,
                    order: "xyz".to_string(),
                })
            }
            (Some(r), None) => Some(r.clone()),
            (None, Some(r)) => Some(r.clone()),
            (None, None) => None,
        }
    };

    (translation, rotation, scale)
}

/// Keyframe for light animation — all fields optional.
#[derive(Debug, Clone)]
pub struct LightKeyframeValue {
    pub position: Option<[f32; 3]>,
    pub direction: Option<[f32; 3]>,
    pub intensity: Option<f32>,
    pub color: Option<crate::glist::ColorRgb>,
}

/// Interpolate light keyframes at time t.
pub fn interpolate_light_keyframes(
    keyframes: &[Keyframe<LightKeyframeValue>],
    t: f32,
) -> LightKeyframeValue {
    if keyframes.is_empty() {
        return LightKeyframeValue {
            position: None,
            direction: None,
            intensity: None,
            color: None,
        };
    }
    if keyframes.len() == 1 {
        return keyframes[0].value.clone();
    }

    // Use KeyframeTrack for segment lookup
    let track = KeyframeTrack::new(keyframes.to_vec());
    let (prev, a_idx, b_idx, next, blend) = track.find_segment_with_neighbors(t);
    let kf = &track.keyframes;
    let a = &kf[a_idx].value;
    let b = &kf[b_idx].value;

    if a_idx == b_idx {
        return a.clone();
    }

    LightKeyframeValue {
        position: match (a.position, b.position) {
            (Some(pa), Some(pb)) => {
                let pp = kf[prev].value.position.unwrap_or(pa);
                let pn = kf[next].value.position.unwrap_or(pb);
                Some(catmull_rom_f32x3(&pp, &pa, &pb, &pn, blend))
            }
            (Some(p), None) | (None, Some(p)) => Some(p),
            (None, None) => None,
        },
        direction: match (a.direction, b.direction) {
            (Some(da), Some(db)) => {
                let dp = kf[prev].value.direction.unwrap_or(da);
                let dn = kf[next].value.direction.unwrap_or(db);
                Some(catmull_rom_f32x3(&dp, &da, &db, &dn, blend))
            }
            (Some(d), None) | (None, Some(d)) => Some(d),
            (None, None) => None,
        },
        intensity: match (a.intensity, b.intensity) {
            (Some(ia), Some(ib)) => {
                let ip = kf[prev].value.intensity.unwrap_or(ia);
                let in_ = kf[next].value.intensity.unwrap_or(ib);
                Some(catmull_rom_f32(ip, ia, ib, in_, blend))
            }
            (Some(i), None) | (None, Some(i)) => Some(i),
            (None, None) => None,
        },
        color: match (&a.color, &b.color) {
            (Some(ca), Some(cb)) => Some(crate::glist::ColorRgb {
                r: ca.r.lerp_to(&cb.r, blend),
                g: ca.g.lerp_to(&cb.g, blend),
                b: ca.b.lerp_to(&cb.b, blend),
            }),
            (Some(c), None) | (None, Some(c)) => Some(c.clone()),
            (None, None) => None,
        },
    }
}

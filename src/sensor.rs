use anyhow::Result;
use bevy::prelude::*;
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::keyframe::{CameraKeyframeValue, Keyframe, KeyframeTrack};
use crate::scene::zup_to_yup;
use crate::xml_helpers::*;

#[derive(Debug)]
pub struct SensorConfig {
    pub width: u32,
    pub height: u32,
    pub focal_length_mm: f32,
    pub pixel_pitch_um: f32,
    #[allow(dead_code)]
    pub aperture: ApertureSpec,
    #[allow(dead_code)]
    pub integration_time: f32,
    pub samples: u32,
    pub position: [f32; 3],
    pub attitude: AttitudeSpec,
    pub framerate: Option<f32>,
    pub time_range: Option<(f32, f32)>,
    pub camera_keyframes: Option<KeyframeTrack<CameraKeyframeValue>>,
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum ApertureSpec {
    FNumber(f32),
    DiameterMm(f32),
}

#[derive(Debug, Clone)]
pub enum AttitudeSpec {
    LookAt {
        target: [f32; 3],
        up: [f32; 3],
    },
    Euler {
        angles: [f32; 3],
        degrees: bool,
        order: String,
    },
}

impl SensorConfig {
    pub fn fov_y_radians(&self) -> f32 {
        let sensor_height_mm = (self.height as f32) * self.pixel_pitch_um / 1000.0;
        2.0 * (sensor_height_mm / (2.0 * self.focal_length_mm)).atan()
    }

    pub fn aspect_ratio(&self) -> f32 {
        self.width as f32 / self.height as f32
    }

    pub fn to_camera_transform(&self) -> Transform {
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

                // Convert from Z-up rotation to Y-up: swap Y and Z angles, negate new Z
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

    /// Whether this sensor config describes an animated sequence.
    pub fn is_animated(&self) -> bool {
        self.framerate.is_some() && self.time_range.is_some()
    }

    /// Total number of output frames. Returns 1 for static scenes.
    pub fn total_frames(&self) -> u32 {
        match (self.framerate, self.time_range) {
            (Some(fps), Some((start, end))) => {
                let duration = (end - start).max(0.0);
                (duration * fps).ceil() as u32 + 1
            }
            _ => 1,
        }
    }

    /// Time in seconds for a given output frame index.
    pub fn time_for_frame(&self, frame_idx: u32) -> f32 {
        match (self.framerate, self.time_range) {
            (Some(fps), Some((start, _end))) => {
                start + frame_idx as f32 / fps
            }
            _ => 0.0,
        }
    }

    /// Get the camera transform at time `t`, using keyframes if available,
    /// falling back to the static position/attitude.
    pub fn camera_transform_at(&self, t: f32) -> Transform {
        if let Some(ref track) = self.camera_keyframes {
            if !track.is_empty() {
                let value = track.sample_smooth(t);
                return value.to_transform();
            }
        }
        self.to_camera_transform()
    }
}

pub fn parse_sensor(xml: &str) -> Result<SensorConfig> {
    let mut reader = Reader::from_str(xml);

    let mut width = 1920u32;
    let mut height = 1080u32;
    let mut focal_length_mm = 50.0f32;
    let mut pixel_pitch_um = 5.0f32;
    let mut aperture = ApertureSpec::FNumber(2.8);
    let mut integration_time = 0.01f32;
    let mut samples: u32 = 1;
    let mut position = [0.0f32; 3];
    let mut attitude = AttitudeSpec::LookAt {
        target: [0.0, 0.0, 0.0],
        up: [0.0, 0.0, 1.0],
    };
    let mut framerate: Option<f32> = None;
    let mut time_range: Option<(f32, f32)> = None;
    let mut camera_keyframes: Option<Vec<Keyframe<CameraKeyframeValue>>> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.name().as_ref() == b"sensor" => {
                parse_sensor_body(
                    &mut reader,
                    &mut width,
                    &mut height,
                    &mut focal_length_mm,
                    &mut pixel_pitch_um,
                    &mut aperture,
                    &mut integration_time,
                    &mut samples,
                    &mut position,
                    &mut attitude,
                    &mut framerate,
                    &mut time_range,
                    &mut camera_keyframes,
                )?;
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML parse error: {}", e)),
            _ => {}
        }
    }

    let camera_keyframes_track = camera_keyframes.map(KeyframeTrack::new);

    Ok(SensorConfig {
        width,
        height,
        focal_length_mm,
        pixel_pitch_um,
        aperture,
        integration_time,
        samples,
        position,
        attitude,
        framerate,
        time_range,
        camera_keyframes: camera_keyframes_track,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_sensor_body(
    reader: &mut Reader<&[u8]>,
    width: &mut u32,
    height: &mut u32,
    focal_length_mm: &mut f32,
    pixel_pitch_um: &mut f32,
    aperture: &mut ApertureSpec,
    integration_time: &mut f32,
    samples: &mut u32,
    position: &mut [f32; 3],
    attitude: &mut AttitudeSpec,
    framerate: &mut Option<f32>,
    time_range: &mut Option<(f32, f32)>,
    camera_keyframes: &mut Option<Vec<Keyframe<CameraKeyframeValue>>>,
) -> Result<()> {
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"pixelcount" => {
                    parse_pixelcount(reader, width, height)?;
                }
                b"focallength" => {
                    *focal_length_mm = read_text_f32(reader)?;
                }
                b"pixelpitch" => {
                    *pixel_pitch_um = read_text_f32(reader)?;
                }
                b"aperture" => {
                    let mode = get_attr(e, "mode").unwrap_or_else(|| "fnumber".to_string());
                    let val = read_text_f32(reader)?;
                    *aperture = match mode.as_str() {
                        "diameter" => ApertureSpec::DiameterMm(val),
                        _ => ApertureSpec::FNumber(val),
                    };
                }
                b"integrationtime" => {
                    *integration_time = read_text_f32(reader)?;
                }
                b"samples" => {
                    *samples = read_text_u32(reader)?;
                }
                b"position" => {
                    *position = parse_nested_point(reader, b"position")?;
                }
                b"attitude" => {
                    let mode = get_attr(e, "mode").unwrap_or_else(|| "lookat".to_string());
                    *attitude = parse_attitude(reader, &mode)?;
                }
                b"framerate" => {
                    *framerate = Some(read_text_f32(reader)?);
                }
                b"timerange" => {
                    *time_range = Some(parse_timerange(reader)?);
                }
                b"keyframes" => {
                    *camera_keyframes = Some(parse_camera_keyframes(reader)?);
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"sensor" => return Ok(()),
            Ok(Event::Eof) => return Ok(()),
            Err(e) => return Err(anyhow::anyhow!("XML error in sensor: {}", e)),
            _ => {}
        }
    }
}

fn parse_pixelcount(
    reader: &mut Reader<&[u8]>,
    width: &mut u32,
    height: &mut u32,
) -> Result<()> {
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"width" => *width = read_text_u32(reader)?,
                b"height" => *height = read_text_u32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"pixelcount" => return Ok(()),
            Ok(Event::Eof) => return Ok(()),
            Err(e) => return Err(anyhow::anyhow!("XML error in pixelcount: {}", e)),
            _ => {}
        }
    }
}

fn parse_timerange(reader: &mut Reader<&[u8]>) -> Result<(f32, f32)> {
    let mut start = 0.0f32;
    let mut end = 1.0f32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"start" => start = read_text_f32(reader)?,
                b"end" => end = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"timerange" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in timerange: {}", e)),
            _ => {}
        }
    }

    Ok((start, end))
}

fn parse_camera_keyframes(reader: &mut Reader<&[u8]>) -> Result<Vec<Keyframe<CameraKeyframeValue>>> {
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.name().as_ref() == b"keyframe" => {
                let t = get_attr(e, "t")
                    .unwrap_or_else(|| "0.0".to_string())
                    .parse::<f32>()
                    .unwrap_or(0.0);
                let kf = parse_camera_keyframe_body(reader, t)?;
                keyframes.push(kf);
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframes" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in camera keyframes: {}", e)),
            _ => {}
        }
    }

    Ok(keyframes)
}

fn parse_camera_keyframe_body(
    reader: &mut Reader<&[u8]>,
    t: f32,
) -> Result<Keyframe<CameraKeyframeValue>> {
    let mut position = [0.0f32; 3];
    let mut attitude = AttitudeSpec::LookAt {
        target: [0.0, 0.0, 0.0],
        up: [0.0, 0.0, 1.0],
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"position" => {
                    position = parse_nested_point(reader, b"position")?;
                }
                b"attitude" => {
                    let mode = get_attr(e, "mode").unwrap_or_else(|| "lookat".to_string());
                    attitude = parse_attitude(reader, &mode)?;
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframe" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in camera keyframe: {}", e)),
            _ => {}
        }
    }

    Ok(Keyframe {
        t,
        value: CameraKeyframeValue { position, attitude },
    })
}

pub fn parse_attitude(reader: &mut Reader<&[u8]>, mode: &str) -> Result<AttitudeSpec> {
    match mode {
        "euler" => parse_attitude_euler(reader),
        _ => parse_attitude_lookat(reader),
    }
}

fn parse_attitude_lookat(reader: &mut Reader<&[u8]>) -> Result<AttitudeSpec> {
    let mut target = [0.0f32; 3];
    let mut up = [0.0, 0.0, 1.0f32]; // default Z-up

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"target" => target = parse_nested_point(reader, b"target")?,
                b"up" => up = parse_nested_point(reader, b"up")?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"attitude" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in attitude lookat: {}", e)),
            _ => {}
        }
    }

    Ok(AttitudeSpec::LookAt { target, up })
}

fn parse_attitude_euler(reader: &mut Reader<&[u8]>) -> Result<AttitudeSpec> {
    let mut angles = [0.0f32; 3];
    let mut degrees = true;
    let mut order = "xyz".to_string();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"angles" => {
                    if let Some(u) = get_attr(e, "units") {
                        degrees = u == "degrees";
                    }
                    if let Some(o) = get_attr(e, "rotationorder") {
                        order = o;
                    }
                    angles = parse_xyz_until(reader, b"angles")?;
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"attitude" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in attitude euler: {}", e)),
            _ => {}
        }
    }

    Ok(AttitudeSpec::Euler {
        angles,
        degrees,
        order,
    })
}

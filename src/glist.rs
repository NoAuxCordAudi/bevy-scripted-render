use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::keyframe::{Keyframe, InstanceKeyframeValue, LightKeyframeValue};
use crate::xml_helpers::*;

/// Parsed GLIST scene
#[derive(Debug)]
pub struct GeometryList {
    pub objects: Vec<Object>,
    pub lights: Vec<LightDef>,
}

#[derive(Debug)]
pub struct Object {
    pub enabled: bool,
    pub base_geometry: Shape,
    pub instances: Vec<StaticInstance>,
    pub dynamic_instances: Vec<DynamicInstance>,
}

/// A dynamic (animated) instance with keyframes for transform over time.
#[derive(Debug)]
pub struct DynamicInstance {
    pub keyframes: Vec<Keyframe<InstanceKeyframeValue>>,
}

#[derive(Debug)]
pub enum Shape {
    Box {
        matid: u32,
        lower: [f32; 3],
        upper: [f32; 3],
    },
    Sphere {
        matid: u32,
        center: [f32; 3],
        radius: f32,
    },
    Cylinder {
        matid: u32,
        point_a: [f32; 3],
        point_b: [f32; 3],
        radius: f32,
        #[allow(dead_code)]
        cap_a: bool,
        #[allow(dead_code)]
        cap_b: bool,
    },
    Disk {
        matid: u32,
        center: [f32; 3],
        normal: [f32; 3],
        radius: f32,
    },
    GroundPlane {
        matid: u32,
        anchor: [f32; 3],
    },
    Glb {
        path: String,
    },
}

#[derive(Debug, Default)]
pub struct StaticInstance {
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<RotationSpec>,
    pub scale: Option<[f32; 3]>,
    pub matrix: Option<[f32; 16]>,
}

#[derive(Debug, Clone)]
pub struct RotationSpec {
    pub angles: [f32; 3],
    pub degrees: bool,
    pub order: String,
}

#[derive(Debug, Clone)]
pub struct ColorRgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Default for ColorRgb {
    fn default() -> Self {
        Self { r: 1.0, g: 1.0, b: 1.0 }
    }
}

#[derive(Debug)]
pub enum AreaShape {
    Sphere { radius: f32 },
    Rectangle { width: f32, height: f32 },
    Disk { radius: f32 },
}

#[derive(Debug)]
pub struct LightDef {
    pub enabled: bool,
    pub kind: LightKind,
    pub keyframes: Vec<Keyframe<LightKeyframeValue>>,
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum LightKind {
    Sun {
        direction: [f32; 3],
        illuminance: f32,
        color: ColorRgb,
        shadows: bool,
    },
    Point {
        position: [f32; 3],
        intensity: f32,
        color: ColorRgb,
        range: f32,
        radius: f32,
        shadows: bool,
    },
    Spot {
        position: [f32; 3],
        direction: [f32; 3],
        intensity: f32,
        color: ColorRgb,
        range: f32,
        radius: f32,
        inner_angle_deg: f32,
        outer_angle_deg: f32,
        shadows: bool,
    },
    Ambient {
        color: ColorRgb,
        brightness: f32,
    },
    Area {
        shape: AreaShape,
        position: [f32; 3],
        direction: [f32; 3],
        intensity: f32,
        color: ColorRgb,
    },
}

/// Parse a GLIST XML string into a GeometryList
pub fn parse_glist(xml: &str) -> Result<GeometryList> {
    let mut reader = Reader::from_str(xml);
    let mut objects = Vec::new();
    let mut lights = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"object" => {
                    let enabled =
                        get_attr(&e, "enabled").unwrap_or_else(|| "true".to_string());
                    let enabled = enabled != "false" && enabled != "0";
                    let obj = parse_object(&mut reader, enabled)?;
                    objects.push(obj);
                }
                b"light" => {
                    let light_type =
                        get_attr(&e, "type").unwrap_or_default();
                    let enabled =
                        get_attr(&e, "enabled").unwrap_or_else(|| "true".to_string());
                    let enabled = enabled != "false" && enabled != "0";
                    let light = parse_light(&mut reader, &light_type, enabled)?;
                    lights.push(light);
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML parse error: {}", e)),
            _ => {}
        }
    }

    Ok(GeometryList { objects, lights })
}

fn parse_object(reader: &mut Reader<&[u8]>, enabled: bool) -> Result<Object> {
    let mut shape: Option<Shape> = None;
    let mut instances = Vec::new();
    let mut dynamic_instances = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                match e.name().as_ref() {
                    b"basegeometry" => {
                        shape = Some(parse_base_geometry(reader)?);
                    }
                    b"staticinstance" => {
                        instances.push(parse_static_instance(reader)?);
                    }
                    b"dynamicinstance" => {
                        dynamic_instances.push(parse_dynamic_instance(reader)?);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) if e.name().as_ref() == b"staticinstance" => {
                instances.push(StaticInstance::default());
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == b"object" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in object: {}", e)),
            _ => {}
        }
    }

    let base_geometry = shape.context("object missing basegeometry")?;
    if instances.is_empty() && dynamic_instances.is_empty() {
        instances.push(StaticInstance::default());
    }

    Ok(Object {
        enabled,
        base_geometry,
        instances,
        dynamic_instances,
    })
}

fn parse_base_geometry(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let shape = match e.name().as_ref() {
                    b"box" => parse_box(reader)?,
                    b"sphere" => parse_sphere(reader)?,
                    b"cylinder" => {
                        let cap_a = get_attr(&e, "cap_a")
                            .map(|v| v == "true")
                            .unwrap_or(true);
                        let cap_b = get_attr(&e, "cap_b")
                            .map(|v| v == "true")
                            .unwrap_or(true);
                        parse_cylinder(reader, cap_a, cap_b)?
                    }
                    b"disk" => parse_disk(reader)?,
                    b"groundplane" => parse_ground_plane(reader)?,
                    b"glb" => parse_glb(reader)?,
                    _ => {
                        skip_element(reader)?;
                        continue;
                    }
                };
                // Consume until </basegeometry>
                consume_until_end(reader, b"basegeometry")?;
                return Ok(shape);
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == b"basegeometry" => {
                return Err(anyhow::anyhow!("basegeometry has no shape"));
            }
            Ok(Event::Eof) => return Err(anyhow::anyhow!("unexpected EOF in basegeometry")),
            Err(e) => return Err(anyhow::anyhow!("XML error in basegeometry: {}", e)),
            _ => {}
        }
    }
}

fn parse_box(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    let mut matid = 0u32;
    let mut lower = [0.0f32; 3];
    let mut upper = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"matid" => matid = read_text_u32(reader)?,
                b"lowerextent" => lower = parse_nested_point(reader, b"lowerextent")?,
                b"upperextent" => upper = parse_nested_point(reader, b"upperextent")?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"box" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in box: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::Box { matid, lower, upper })
}

fn parse_sphere(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    let mut matid = 0u32;
    let mut center = [0.0f32; 3];
    let mut radius = 1.0f32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"matid" => matid = read_text_u32(reader)?,
                b"center" => center = parse_nested_point(reader, b"center")?,
                b"radius" => radius = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"sphere" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in sphere: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::Sphere {
        matid,
        center,
        radius,
    })
}

fn parse_cylinder(reader: &mut Reader<&[u8]>, cap_a: bool, cap_b: bool) -> Result<Shape> {
    let mut matid = 0u32;
    let mut point_a = [0.0f32; 3];
    let mut point_b = [0.0, 0.0, 1.0f32];
    let mut radius = 1.0f32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"matid" => matid = read_text_u32(reader)?,
                b"point_a" => point_a = parse_nested_point(reader, b"point_a")?,
                b"point_b" => point_b = parse_nested_point(reader, b"point_b")?,
                b"radius" => radius = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"cylinder" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in cylinder: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::Cylinder {
        matid,
        point_a,
        point_b,
        radius,
        cap_a,
        cap_b,
    })
}

fn parse_disk(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    let mut matid = 0u32;
    let mut center = [0.0f32; 3];
    let mut normal = [0.0, 0.0, 1.0f32];
    let mut radius = 1.0f32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"matid" => matid = read_text_u32(reader)?,
                b"center" => center = parse_nested_point(reader, b"center")?,
                b"normal" => normal = parse_nested_point(reader, b"normal")?,
                b"radius" => radius = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"disk" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in disk: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::Disk {
        matid,
        center,
        normal,
        radius,
    })
}

fn parse_ground_plane(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    let mut matid = 0u32;
    let mut anchor = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"matid" => matid = read_text_u32(reader)?,
                b"anchor" => anchor = parse_nested_point(reader, b"anchor")?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"groundplane" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in groundplane: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::GroundPlane { matid, anchor })
}

fn parse_glb(reader: &mut Reader<&[u8]>) -> Result<Shape> {
    let mut path = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"path" => path = read_text_string(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"glb" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in glb: {}", e)),
            _ => {}
        }
    }

    Ok(Shape::Glb {
        path: path.trim().to_string(),
    })
}

fn parse_static_instance(reader: &mut Reader<&[u8]>) -> Result<StaticInstance> {
    let mut inst = StaticInstance::default();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"translation" => {
                    inst.translation = Some(parse_nested_point(reader, b"translation")?);
                }
                b"rotation" => {
                    let units = get_attr(&e, "units").unwrap_or_else(|| "degrees".to_string());
                    let order =
                        get_attr(&e, "rotationorder").unwrap_or_else(|| "xyz".to_string());
                    let angles = parse_nested_triple(reader, b"rotation")?;
                    inst.rotation = Some(RotationSpec {
                        angles,
                        degrees: units == "degrees",
                        order,
                    });
                }
                b"scale" => {
                    inst.scale = Some(parse_nested_triple(reader, b"scale")?);
                }
                b"matrix" => {
                    let text = read_text_string(reader)?;
                    let vals: Vec<f32> = text
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.trim().parse::<f32>())
                        .collect::<std::result::Result<Vec<_>, _>>()
                        .context("failed to parse matrix values")?;
                    if vals.len() == 16 {
                        let mut m = [0.0f32; 16];
                        m.copy_from_slice(&vals);
                        inst.matrix = Some(m);
                    }
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"staticinstance" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in staticinstance: {}", e)),
            _ => {}
        }
    }

    Ok(inst)
}

fn parse_light(
    reader: &mut Reader<&[u8]>,
    light_type: &str,
    enabled: bool,
) -> Result<LightDef> {
    let (kind, keyframes) = match light_type {
        "sun" => parse_sun_light(reader)?,
        "point" => parse_point_light(reader)?,
        "spot" => parse_spot_light(reader)?,
        "ambient" => parse_ambient_light(reader)?,
        "area" => parse_area_light(reader)?,
        other => {
            consume_until_end(reader, b"light")?;
            return Err(anyhow::anyhow!("unknown light type: '{}'", other));
        }
    };
    Ok(LightDef { enabled, kind, keyframes })
}

fn parse_sun_light(reader: &mut Reader<&[u8]>) -> Result<(LightKind, Vec<Keyframe<LightKeyframeValue>>)> {
    let mut direction = [-1.0, -1.0, -1.0f32];
    let mut illuminance = 10000.0f32;
    let mut color = ColorRgb::default();
    let mut shadows = true;
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"direction" => direction = parse_nested_point(reader, b"direction")?,
                b"illuminance" => illuminance = read_text_f32(reader)?,
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = ColorRgb { r: c[0], g: c[1], b: c[2] };
                }
                b"shadows" => shadows = read_text_bool(reader, true)?,
                b"keyframes" => keyframes = parse_light_keyframes(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"light" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in sun light: {}", e)),
            _ => {}
        }
    }

    Ok((LightKind::Sun { direction, illuminance, color, shadows }, keyframes))
}

fn parse_point_light(reader: &mut Reader<&[u8]>) -> Result<(LightKind, Vec<Keyframe<LightKeyframeValue>>)> {
    let mut position = [0.0f32; 3];
    let mut intensity = 800.0f32;
    let mut color = ColorRgb::default();
    let mut range = 20.0f32;
    let mut radius = 0.0f32;
    let mut shadows = true;
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"position" => position = parse_nested_point(reader, b"position")?,
                b"intensity" => intensity = read_text_f32(reader)?,
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = ColorRgb { r: c[0], g: c[1], b: c[2] };
                }
                b"range" => range = read_text_f32(reader)?,
                b"radius" => radius = read_text_f32(reader)?,
                b"shadows" => shadows = read_text_bool(reader, true)?,
                b"keyframes" => keyframes = parse_light_keyframes(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"light" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in point light: {}", e)),
            _ => {}
        }
    }

    Ok((LightKind::Point { position, intensity, color, range, radius, shadows }, keyframes))
}

fn parse_spot_light(reader: &mut Reader<&[u8]>) -> Result<(LightKind, Vec<Keyframe<LightKeyframeValue>>)> {
    let mut position = [0.0f32; 3];
    let mut direction = [0.0, 0.0, -1.0f32];
    let mut intensity = 1200.0f32;
    let mut color = ColorRgb::default();
    let mut range = 20.0f32;
    let mut radius = 0.0f32;
    let mut inner_angle_deg = 20.0f32;
    let mut outer_angle_deg = 30.0f32;
    let mut shadows = true;
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"position" => position = parse_nested_point(reader, b"position")?,
                b"direction" => direction = parse_nested_point(reader, b"direction")?,
                b"intensity" => intensity = read_text_f32(reader)?,
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = ColorRgb { r: c[0], g: c[1], b: c[2] };
                }
                b"range" => range = read_text_f32(reader)?,
                b"radius" => radius = read_text_f32(reader)?,
                b"innerangle" => inner_angle_deg = read_text_f32(reader)?,
                b"outerangle" => outer_angle_deg = read_text_f32(reader)?,
                b"shadows" => shadows = read_text_bool(reader, true)?,
                b"keyframes" => keyframes = parse_light_keyframes(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"light" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in spot light: {}", e)),
            _ => {}
        }
    }

    Ok((LightKind::Spot {
        position, direction, intensity, color, range, radius,
        inner_angle_deg, outer_angle_deg, shadows,
    }, keyframes))
}

fn parse_ambient_light(reader: &mut Reader<&[u8]>) -> Result<(LightKind, Vec<Keyframe<LightKeyframeValue>>)> {
    let mut color = ColorRgb::default();
    let mut brightness = 300.0f32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = ColorRgb { r: c[0], g: c[1], b: c[2] };
                }
                b"brightness" => brightness = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"light" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in ambient light: {}", e)),
            _ => {}
        }
    }

    Ok((LightKind::Ambient { color, brightness }, Vec::new()))
}

fn parse_area_light(reader: &mut Reader<&[u8]>) -> Result<(LightKind, Vec<Keyframe<LightKeyframeValue>>)> {
    let mut shape_str = String::from("sphere");
    let mut position = [0.0f32; 3];
    let mut direction = [0.0, 0.0, -1.0f32];
    let mut intensity = 5000.0f32;
    let mut color = ColorRgb::default();
    let mut radius = 0.5f32;
    let mut width = 1.0f32;
    let mut height = 0.5f32;
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"shape" => shape_str = read_text_string(reader)?,
                b"position" => position = parse_nested_point(reader, b"position")?,
                b"direction" => direction = parse_nested_point(reader, b"direction")?,
                b"intensity" => intensity = read_text_f32(reader)?,
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = ColorRgb { r: c[0], g: c[1], b: c[2] };
                }
                b"radius" => radius = read_text_f32(reader)?,
                b"width" => width = read_text_f32(reader)?,
                b"height" => height = read_text_f32(reader)?,
                b"keyframes" => keyframes = parse_light_keyframes(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"light" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in area light: {}", e)),
            _ => {}
        }
    }

    let shape = match shape_str.trim().to_lowercase().as_str() {
        "sphere" => AreaShape::Sphere { radius },
        "rectangle" | "rect" => AreaShape::Rectangle { width, height },
        "disk" | "disc" => AreaShape::Disk { radius },
        other => return Err(anyhow::anyhow!("unknown area light shape: '{}'", other)),
    };

    Ok((LightKind::Area { shape, position, direction, intensity, color }, keyframes))
}

fn parse_dynamic_instance(reader: &mut Reader<&[u8]>) -> Result<DynamicInstance> {
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"keyframes" => {
                    keyframes = parse_instance_keyframes(reader)?;
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"dynamicinstance" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in dynamicinstance: {}", e)),
            _ => {}
        }
    }

    Ok(DynamicInstance { keyframes })
}

fn parse_instance_keyframes(reader: &mut Reader<&[u8]>) -> Result<Vec<Keyframe<InstanceKeyframeValue>>> {
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.name().as_ref() == b"keyframe" => {
                let t = get_attr(e, "t")
                    .unwrap_or_else(|| "0.0".to_string())
                    .parse::<f32>()
                    .unwrap_or(0.0);
                let kf = parse_instance_keyframe_body(reader, t)?;
                keyframes.push(kf);
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframes" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in instance keyframes: {}", e)),
            _ => {}
        }
    }

    Ok(keyframes)
}

fn parse_instance_keyframe_body(
    reader: &mut Reader<&[u8]>,
    t: f32,
) -> Result<Keyframe<InstanceKeyframeValue>> {
    let mut translation = None;
    let mut rotation = None;
    let mut scale = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"translation" => {
                    translation = Some(parse_nested_point(reader, b"translation")?);
                }
                b"rotation" => {
                    let units = get_attr(e, "units").unwrap_or_else(|| "degrees".to_string());
                    let order = get_attr(e, "rotationorder").unwrap_or_else(|| "xyz".to_string());
                    let angles = parse_nested_triple(reader, b"rotation")?;
                    rotation = Some(RotationSpec {
                        angles,
                        degrees: units == "degrees",
                        order,
                    });
                }
                b"scale" => {
                    scale = Some(parse_nested_triple(reader, b"scale")?);
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframe" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in instance keyframe: {}", e)),
            _ => {}
        }
    }

    Ok(Keyframe {
        t,
        value: InstanceKeyframeValue {
            translation,
            rotation,
            scale,
        },
    })
}

fn parse_light_keyframes(reader: &mut Reader<&[u8]>) -> Result<Vec<Keyframe<LightKeyframeValue>>> {
    let mut keyframes = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.name().as_ref() == b"keyframe" => {
                let t = get_attr(e, "t")
                    .unwrap_or_else(|| "0.0".to_string())
                    .parse::<f32>()
                    .unwrap_or(0.0);
                let kf = parse_light_keyframe_body(reader, t)?;
                keyframes.push(kf);
            }
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframes" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in light keyframes: {}", e)),
            _ => {}
        }
    }

    Ok(keyframes)
}

fn parse_light_keyframe_body(
    reader: &mut Reader<&[u8]>,
    t: f32,
) -> Result<Keyframe<LightKeyframeValue>> {
    let mut position = None;
    let mut direction = None;
    let mut intensity = None;
    let mut color = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"position" => {
                    position = Some(parse_nested_point(reader, b"position")?);
                }
                b"direction" => {
                    direction = Some(parse_nested_point(reader, b"direction")?);
                }
                b"intensity" => {
                    intensity = Some(read_text_f32(reader)?);
                }
                b"color" => {
                    let c = parse_color_rgb(reader, b"color")?;
                    color = Some(ColorRgb { r: c[0], g: c[1], b: c[2] });
                }
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == b"keyframe" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML error in light keyframe: {}", e)),
            _ => {}
        }
    }

    Ok(Keyframe {
        t,
        value: LightKeyframeValue {
            position,
            direction,
            intensity,
            color,
        },
    })
}


use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

/// Parsed GLIST scene
#[derive(Debug)]
pub struct GeometryList {
    pub objects: Vec<Object>,
}

#[derive(Debug)]
pub struct Object {
    pub enabled: bool,
    pub base_geometry: Shape,
    pub instances: Vec<StaticInstance>,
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

#[derive(Debug)]
pub struct RotationSpec {
    pub angles: [f32; 3],
    pub degrees: bool,
    pub order: String,
}

/// Parse a GLIST XML string into a GeometryList
pub fn parse_glist(xml: &str) -> Result<GeometryList> {
    let mut reader = Reader::from_str(xml);
    let mut objects = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) if e.name().as_ref() == b"object" => {
                let enabled = get_attr(&e, "enabled").unwrap_or_else(|| "true".to_string());
                let enabled = enabled != "false" && enabled != "0";
                let obj = parse_object(&mut reader, enabled)?;
                objects.push(obj);
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("XML parse error: {}", e)),
            _ => {}
        }
    }

    Ok(GeometryList { objects })
}

fn get_attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == name.as_bytes() {
            return String::from_utf8(attr.value.to_vec()).ok();
        }
    }
    None
}

fn parse_object(reader: &mut Reader<&[u8]>, enabled: bool) -> Result<Object> {
    let mut shape: Option<Shape> = None;
    let mut instances = Vec::new();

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
    if instances.is_empty() {
        instances.push(StaticInstance::default());
    }

    Ok(Object {
        enabled,
        base_geometry,
        instances,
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

/// Parse a point nested like: <wrapper><point><x>1</x><y>2</y><z>3</z></point></wrapper>
fn parse_nested_point(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
    let mut point = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"point" => point = parse_point_xyz(reader)?,
                b"x" => point[0] = read_text_f32(reader)?,
                b"y" => point[1] = read_text_f32(reader)?,
                b"z" => point[2] = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == end_tag => return Ok(point),
            Ok(Event::Eof) => return Ok(point),
            Err(e) => return Err(anyhow::anyhow!("XML error in nested point: {}", e)),
            _ => {}
        }
    }
}

/// Parse a cartesiantriple nested like: <wrapper><cartesiantriple><x>1</x><y>2</y><z>3</z></cartesiantriple></wrapper>
fn parse_nested_triple(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
    let mut triple = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"cartesiantriple" | b"point" => triple = parse_point_xyz(reader)?,
                b"x" => triple[0] = read_text_f32(reader)?,
                b"y" => triple[1] = read_text_f32(reader)?,
                b"z" => triple[2] = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == end_tag => return Ok(triple),
            Ok(Event::Eof) => return Ok(triple),
            Err(e) => return Err(anyhow::anyhow!("XML error in nested triple: {}", e)),
            _ => {}
        }
    }
}

fn parse_point_xyz(reader: &mut Reader<&[u8]>) -> Result<[f32; 3]> {
    let mut point = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"x" => point[0] = read_text_f32(reader)?,
                b"y" => point[1] = read_text_f32(reader)?,
                b"z" => point[2] = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e))
                if e.name().as_ref() == b"point"
                    || e.name().as_ref() == b"cartesiantriple" =>
            {
                return Ok(point);
            }
            Ok(Event::Eof) => return Ok(point),
            Err(e) => return Err(anyhow::anyhow!("XML error in point: {}", e)),
            _ => {}
        }
    }
}

fn read_text_f32(reader: &mut Reader<&[u8]>) -> Result<f32> {
    let text = read_text_string(reader)?;
    text.trim()
        .parse::<f32>()
        .with_context(|| format!("failed to parse f32: '{}'", text))
}

fn read_text_u32(reader: &mut Reader<&[u8]>) -> Result<u32> {
    let text = read_text_string(reader)?;
    text.trim()
        .parse::<u32>()
        .with_context(|| format!("failed to parse u32: '{}'", text))
}

fn read_text_string(reader: &mut Reader<&[u8]>) -> Result<String> {
    let mut text = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Text(e)) => {
                text.push_str(&e.unescape().unwrap_or_default());
            }
            Ok(Event::End(_)) => return Ok(text),
            Ok(Event::Eof) => return Ok(text),
            Err(e) => return Err(anyhow::anyhow!("XML error reading text: {}", e)),
            _ => {}
        }
    }
}

fn skip_element(reader: &mut Reader<&[u8]>) -> Result<()> {
    let mut depth = 1u32;
    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => depth += 1,
            Ok(Event::End(_)) => {
                depth -= 1;
                if depth == 0 {
                    return Ok(());
                }
            }
            Ok(Event::Eof) => return Ok(()),
            Err(e) => return Err(anyhow::anyhow!("XML error skipping element: {}", e)),
            _ => {}
        }
    }
}

fn consume_until_end(reader: &mut Reader<&[u8]>, tag: &[u8]) -> Result<()> {
    let mut depth = 1u32;
    loop {
        match reader.read_event() {
            Ok(Event::Start(_)) => depth += 1,
            Ok(Event::End(ref e)) => {
                if e.name().as_ref() == tag && depth == 1 {
                    return Ok(());
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => return Ok(()),
            Err(e) => return Err(anyhow::anyhow!("XML error consuming until end: {}", e)),
            _ => {}
        }
    }
}

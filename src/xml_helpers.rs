use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

pub fn get_attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == name.as_bytes() {
            return String::from_utf8(attr.value.to_vec()).ok();
        }
    }
    None
}

pub fn read_text_f32(reader: &mut Reader<&[u8]>) -> Result<f32> {
    let text = read_text_string(reader)?;
    text.trim()
        .parse::<f32>()
        .with_context(|| format!("failed to parse f32: '{}'", text))
}

pub fn read_text_u32(reader: &mut Reader<&[u8]>) -> Result<u32> {
    let text = read_text_string(reader)?;
    text.trim()
        .parse::<u32>()
        .with_context(|| format!("failed to parse u32: '{}'", text))
}

pub fn read_text_string(reader: &mut Reader<&[u8]>) -> Result<String> {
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

/// Parse a point nested like: <wrapper><point><x>1</x><y>2</y><z>3</z></point></wrapper>
pub fn parse_nested_point(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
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

/// Parse <x>/<y>/<z> children until </point> or </cartesiantriple>
pub fn parse_point_xyz(reader: &mut Reader<&[u8]>) -> Result<[f32; 3]> {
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

/// Parse <x>/<y>/<z> children until the given end tag (generic version of parse_point_xyz)
pub fn parse_xyz_until(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
    let mut vals = [0.0f32; 3];

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"x" => vals[0] = read_text_f32(reader)?,
                b"y" => vals[1] = read_text_f32(reader)?,
                b"z" => vals[2] = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == end_tag => return Ok(vals),
            Ok(Event::Eof) => return Ok(vals),
            Err(e) => return Err(anyhow::anyhow!("XML error in parse_xyz_until: {}", e)),
            _ => {}
        }
    }
}

/// Parse a cartesiantriple nested like: <wrapper><cartesiantriple><x>1</x><y>2</y><z>3</z></cartesiantriple></wrapper>
pub fn parse_nested_triple(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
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

/// Parse `<r>/<g>/<b>` children until the given end tag
pub fn parse_color_rgb(reader: &mut Reader<&[u8]>, end_tag: &[u8]) -> Result<[f32; 3]> {
    let mut vals = [1.0f32; 3]; // default white

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"r" => vals[0] = read_text_f32(reader)?,
                b"g" => vals[1] = read_text_f32(reader)?,
                b"b" => vals[2] = read_text_f32(reader)?,
                _ => skip_element(reader)?,
            },
            Ok(Event::End(ref e)) if e.name().as_ref() == end_tag => return Ok(vals),
            Ok(Event::Eof) => return Ok(vals),
            Err(e) => return Err(anyhow::anyhow!("XML error in parse_color_rgb: {}", e)),
            _ => {}
        }
    }
}

pub fn read_text_bool(reader: &mut Reader<&[u8]>, default: bool) -> Result<bool> {
    let text = read_text_string(reader)?;
    match text.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        "" => Ok(default),
        other => Err(anyhow::anyhow!("invalid boolean value: '{}'", other)),
    }
}

pub fn skip_element(reader: &mut Reader<&[u8]>) -> Result<()> {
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

pub fn consume_until_end(reader: &mut Reader<&[u8]>, tag: &[u8]) -> Result<()> {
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

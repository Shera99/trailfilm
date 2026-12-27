//! Чтение GPX: точки маршрута, высоты и разрывы.

/// Точка трека. `ele` отсутствует, если в файле нет высоты.
#[derive(Debug, Clone, Copy)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
    pub ele: Option<f64>,
    /// С этой точки начинается новый кусок: линию к ней не проводим.
    pub starts_segment: bool,
}

#[derive(Debug)]
pub struct Gpx {
    pub name: Option<String>,
    pub points: Vec<Point>,
}

/// Разрыв внутри куска длиннее этого считается переездом, а не частью пути.
const GAP_METERS: f64 = 2000.0;
/// Новый кусок трека ближе этого к предыдущему просто продолжает его.
const JOIN_METERS: f64 = 50.0;

/// Расстояние по поверхности Земли в метрах.
pub fn distance(a: &Point, b: &Point) -> f64 {
    let (la, lb) = (a.lat.to_radians(), b.lat.to_radians());
    let h = ((lb - la) / 2.0).sin().powi(2)
        + la.cos() * lb.cos() * ((b.lon - a.lon).to_radians() / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().asin()
}

/// Разбирает GPX: сначала треки (`trkpt`), а если их нет, маршруты (`rtept`).
pub fn parse(xml: &str) -> Result<Gpx, String> {
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("not a valid GPX file: {e}"))?;
    let mut points: Vec<Point> = Vec::new();
    for (point_tag, group_tag) in [("trkpt", "trkseg"), ("rtept", "rte")] {
        for group in doc.descendants().filter(|n| n.tag_name().name() == group_tag) {
            let mut first = true;
            for node in group.children().filter(|n| n.tag_name().name() == point_tag) {
                let number = |key: &str| node.attribute(key).and_then(|v| v.trim().parse::<f64>().ok());
                let (Some(lat), Some(lon)) = (number("lat"), number("lon")) else {
                    continue;
                };
                if !(-85.0..=85.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    continue;
                }
                let ele = node
                    .children()
                    .find(|n| n.tag_name().name() == "ele")
                    .and_then(|n| n.text())
                    .and_then(|t| t.trim().parse::<f64>().ok())
                    .filter(|e| e.is_finite());
                let mut point = Point { lat, lon, ele, starts_segment: true };
                if let Some(last) = points.last() {
                    let gap = distance(last, &point);
                    point.starts_segment = gap > if first { JOIN_METERS } else { GAP_METERS };
                }
                first = false;
                points.push(point);
            }
        }
        if !points.is_empty() {
            break;
        }
    }
    if points.len() < 2 {
        return Err("the file has no track with at least two points".into());
    }
    let name = doc
        .descendants()
        .filter(|n| matches!(n.tag_name().name(), "trk" | "rte" | "metadata"))
        .flat_map(|n| n.children())
        .filter(|n| n.tag_name().name() == "name")
        .find_map(|n| n.text().map(str::trim).filter(|t| !t.is_empty()).map(String::from));
    Ok(Gpx { name, points })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACK: &str = r#"<?xml version="1.0"?>
<gpx xmlns="http://www.topografix.com/GPX/1/1"><trk><name> Walk </name><trkseg>
<trkpt lat="46.0" lon="13.0"><ele>100</ele></trkpt>
<trkpt lat="46.001" lon="13.0"/>
</trkseg><trkseg><trkpt lat="47.0" lon="13.0"><ele>bad</ele></trkpt></trkseg></trk></gpx>"#;

    #[test]
    fn reads_points_names_and_gaps() {
        let gpx = parse(TRACK).unwrap();
        assert_eq!(gpx.name.as_deref(), Some("Walk"));
        assert_eq!(gpx.points.len(), 3);
        assert_eq!(gpx.points[0].ele, Some(100.0));
        assert_eq!(gpx.points[1].ele, None);
        assert!(!gpx.points[1].starts_segment);
        assert!(gpx.points[2].starts_segment);
        assert_eq!(gpx.points[2].ele, None);
    }

    #[test]
    fn falls_back_to_route_points() {
        let xml = r#"<gpx><rte><rtept lat="1" lon="1"/><rtept lat="1.001" lon="1"/></rte></gpx>"#;
        assert_eq!(parse(xml).unwrap().points.len(), 2);
    }

    #[test]
    fn rejects_empty_and_broken_files() {
        assert!(parse("<gpx/>").is_err());
        assert!(parse("not xml").is_err());
    }

    #[test]
    fn measures_one_degree_of_latitude() {
        let at = |lat| Point { lat, lon: 0.0, ele: None, starts_segment: false };
        assert!((distance(&at(0.0), &at(1.0)) - 111_195.0).abs() < 10.0);
    }
}

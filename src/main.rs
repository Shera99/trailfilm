//! trailfilm: трек GPX → видео с 3D-пролётом над рельефом.

mod gpx;
mod overlay;
mod render;
mod route;
mod scene;
mod terrain;
mod tiles;
mod video;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const HELP: &str = "trailfilm — turn a GPX track into a 3D flyover video

Usage: trailfilm TRACK.gpx [options]

  -o, --output FILE    video file (default: TRACK.mp4)
  --title TEXT         title (default: name from the file)
  --subtitle TEXT      second line under the title
  -s, --seconds N      length of the flight, 5-600 (default 20)
  --square, --landscape, --size WxH
                       picture format (default 1080x1920, vertical)
  --fps N              10-60 (default 30)
  --imperial           miles and feet
  --poster FILE        save only the opening view as PNG
  --cache DIR          where downloaded map tiles are kept
  --offline            never download, use the cache only
  --credits            print map data credits
  -h, --help           this help
  -V, --version        version

Your track stays on your computer. Map tiles around it are downloaded from
public servers (AWS Terrain Tiles and EOX), which therefore see the area.";

const CREDITS: &str = "Imagery: EOxCloudless https://cloudless.eox.at by EOX IT Services GmbH
(Contains modified Copernicus Sentinel data 2016 & 2017), CC BY 4.0.

Elevation: Terrain Tiles, https://registry.opendata.aws/terrain-tiles
ArcticDEM: DEM(s) were created from DigitalGlobe, Inc. imagery and funded under National
Science Foundation awards 1043681, 1559691 and 1542736.
Australia terrain data (c) Commonwealth of Australia (Geoscience Australia) 2017.
Austria terrain data (c) offene Daten Osterreichs - Digitales Gelandemodell (DGM) Osterreich.
Canada terrain data contains information licensed under the Open Government Licence - Canada.
Europe terrain data produced using Copernicus data and information funded by the European
Union - EU-DEM layers.
Global ETOPO1 terrain data: U.S. National Oceanic and Atmospheric Administration.
Mexico terrain data source: INEGI, Continental relief, 2016.
New Zealand terrain data Copyright 2011 Crown copyright (c) Land Information New Zealand
and the New Zealand Government (All rights reserved).
Norway terrain data (c) Kartverket.
United Kingdom terrain data (c) Environment Agency copyright and/or database right 2015.
All rights reserved.
United States 3DEP (formerly NED) and global GMTED2010 and SRTM terrain data courtesy of
the U.S. Geological Survey.";

#[derive(Debug, PartialEq)]
struct Options {
    input: PathBuf,
    output: Option<PathBuf>,
    title: Option<String>,
    subtitle: String,
    seconds: f64,
    size: (u32, u32),
    fps: u32,
    imperial: bool,
    poster: Option<PathBuf>,
    cache: Option<PathBuf>,
    offline: bool,
}

#[derive(Debug, PartialEq)]
enum Command {
    Render(Box<Options>),
    Print(String),
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut input = None;
    let mut options = Options {
        input: PathBuf::new(),
        output: None,
        title: None,
        subtitle: String::new(),
        seconds: 20.0,
        size: (1080, 1920),
        fps: 30,
        imperial: false,
        poster: None,
        cache: None,
        offline: false,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Print(HELP.into())),
            "-V" | "--version" => return Ok(Command::Print(concat!("trailfilm ", env!("CARGO_PKG_VERSION")).into())),
            "--credits" => return Ok(Command::Print(CREDITS.into())),
            "-o" | "--output" => options.output = Some(value()?.into()),
            "--title" => options.title = Some(value()?),
            "--subtitle" => options.subtitle = value()?,
            "-s" | "--seconds" => options.seconds = number(&value()?, 5, 600)?.into(),
            "--fps" => options.fps = number(&value()?, 10, 60)?,
            "--square" => options.size = (1080, 1080),
            "--landscape" => options.size = (1920, 1080),
            "--size" => options.size = size(&value()?)?,
            "--imperial" => options.imperial = true,
            "--poster" => options.poster = Some(value()?.into()),
            "--cache" => options.cache = Some(value()?.into()),
            "--offline" => options.offline = true,
            _ if arg.starts_with('-') && arg.len() > 1 => return Err(format!("unknown option {arg}")),
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => return Err(format!("unexpected argument {arg}")),
        }
    }
    options.input = input.ok_or("no GPX file given (try --help)")?;
    Ok(Command::Render(Box::new(options)))
}

fn number(text: &str, low: u32, high: u32) -> Result<u32, String> {
    text.parse()
        .ok()
        .filter(|n| (low..=high).contains(n))
        .ok_or(format!("expected a whole number from {low} to {high}, got {text}"))
}

fn size(text: &str) -> Result<(u32, u32), String> {
    let (w, h) = text.split_once('x').ok_or(format!("size must look like 1080x1920, got {text}"))?;
    let (w, h) = (number(w, 160, 3840)?, number(h, 160, 3840)?);
    // кодировщику видео нужны чётные стороны
    if w % 2 != 0 || h % 2 != 0 {
        return Err("width and height must be even".into());
    }
    Ok((w, h))
}

fn run(options: &Options) -> Result<(), String> {
    let started = Instant::now();
    let xml = std::fs::read_to_string(&options.input)
        .map_err(|e| format!("cannot read {}: {e}", options.input.display()))?;
    let track = gpx::parse(&xml)?;
    let area = tiles::area(&track.points)?;
    let cache = options.cache.clone().unwrap_or_else(tiles::default_cache);
    let store = tiles::Store::new(cache, options.offline);
    store.fetch(area)?;

    eprintln!("building the landscape…");
    // на больших маршрутах издалека горы выглядят плоскими
    let exaggeration = if route::extent(&track.points) > 10_000.0 { 1.3 } else { 1.0 };
    let terrain = terrain::Terrain::load(&store, area, exaggeration)?;
    let route = route::Route::new(&track.points, &terrain);
    if route.length() < 1.0 {
        return Err("the track does not move anywhere".into());
    }

    let (width, height) = options.size;
    let title = options.title.clone().or(track.name).unwrap_or_else(|| {
        options.input.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    });
    let caption = overlay::Caption {
        title,
        subtitle: options.subtitle.clone(),
        length: route.length(),
        highest: route.highest(),
        gain: route.gain(),
        imperial: options.imperial,
    };
    let painter = overlay::Painter::new(width, height)?;
    let mut renderer = render::Renderer::new(width, height);
    let mut director = scene::Director::new(&terrain, &route, options.seconds, options.fps, renderer.aspect());
    let mut frame = Vec::new();

    if let Some(poster) = &options.poster {
        let stats = director.draw(&mut renderer, 0.0);
        renderer.resolve(&mut frame);
        painter.draw(&mut frame, &caption, stats);
        image::save_buffer_with_format(poster, &frame, width, height, image::ColorType::Rgba8, image::ImageFormat::Png)
            .map_err(|e| format!("cannot write {}: {e}", poster.display()))?;
        eprintln!("saved {}", poster.display());
        return Ok(());
    }

    let output = options.output.clone().unwrap_or_else(|| {
        let name = options.input.file_stem().unwrap_or_default();
        PathBuf::from(name).with_extension("mp4")
    });
    if output == options.input {
        return Err("the output would overwrite the track".into());
    }
    let mut video = video::Video::create(&output, width, height, options.fps);
    let frames = director.frames();
    for n in 0..frames {
        let stats = director.draw(&mut renderer, f64::from(n) / f64::from(options.fps));
        renderer.resolve(&mut frame);
        painter.draw(&mut frame, &caption, stats);
        video.push(&frame)?;
        if n % options.fps == 0 {
            eprint!("\rrendering {:>3}%", n * 100 / frames);
            let _ = std::io::stderr().flush();
        }
    }
    video.finish()?;
    eprintln!("\rsaved {} ({:.0} s of video in {:.0} s)", output.display(), director.duration(), started.elapsed().as_secs_f64());
    Ok(())
}

fn main() -> ExitCode {
    let result = parse(std::env::args().skip(1)).and_then(|command| match command {
        Command::Print(text) => {
            println!("{text}");
            Ok(())
        }
        Command::Render(options) => run(&options),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("trailfilm: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn reads_options() {
        let Ok(Command::Render(o)) = args("walk.gpx --square -s 40 --imperial -o out.mp4") else {
            panic!("команда не разобрана");
        };
        assert_eq!((o.size, o.seconds, o.imperial), ((1080, 1080), 40.0, true));
        assert_eq!(o.output, Some("out.mp4".into()));
    }

    #[test]
    fn rejects_bad_input() {
        for line in ["", "a.gpx --size 101x200", "a.gpx --seconds 2", "a.gpx --bogus", "a.gpx b.gpx", "a.gpx -o"] {
            assert!(args(line).is_err(), "{line}");
        }
    }

    #[test]
    fn help_wins() {
        assert!(matches!(args("--help"), Ok(Command::Print(_))));
    }
}

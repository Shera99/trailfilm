# trailfilm

Turn a GPX track from your watch, phone or Strava into a short 3D flyover video.

![A loop around the Matterhorn seen from above](assets/overview.jpg)

The picture shows [a made-up sample loop](examples/matterhorn-loop.gpx) (not a real trail); try `trailfilm examples/matterhorn-loop.gpx`.

```sh
trailfilm hike.gpx                       # → hike.mp4, 1080x1920, vertical
trailfilm hike.gpx --landscape           # 1920x1080
trailfilm hike.gpx --title "Day three"   # your own title
trailfilm hike.gpx --poster cover.png    # just the opening view
```

The video opens on the whole route, dives to the start, follows you along the trail with distance, altitude and climb counting up, and pulls back at the end.

- **One binary.** No account, no browser, no ffmpeg, no graphics card.
- **Anywhere on Earth** between 85° north and south.
- **Your track stays on your computer.** Only the map tiles around it are downloaded.

## Install

Download the archive for your system from Releases, unpack it and run `trailfilm`.

The binaries are not signed. On macOS, a file downloaded with a browser is blocked until you run `xattr -d com.apple.quarantine trailfilm`; Windows SmartScreen may ask you to confirm.

From source (Rust 1.90+ and a C++ compiler for the bundled video encoder):

```sh
cargo install --path .
```

## Options

| Option | Meaning |
|---|---|
| `-o, --output FILE` | video file (default `<track>.mp4`) |
| `--title TEXT`, `--subtitle TEXT` | captions (default title: the name in the file) |
| `-s, --seconds N` | length of the flight, 5–600 (default 20; the video is 9.5 s longer) |
| `--square`, `--landscape`, `--size WxH` | picture format |
| `--fps N` | 10–60 (default 30) |
| `--imperial` | miles and feet |
| `--poster FILE` | save only the opening view as PNG |
| `--cache DIR` | where downloaded tiles are kept |
| `--offline` | use cached tiles only |
| `--credits` | map data credits |

A 30-second vertical video takes about a minute on an 8-core Apple Silicon Mac, plus the first download of the map (a few megabytes for a walk, about 35 MB for a 170 km tour).

## Map data

- Imagery: [EOxCloudless](https://cloudless.eox.at) by EOX IT Services GmbH (contains modified Copernicus Sentinel data 2016 & 2017), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Only the 2016 layer is used; later years do not allow commercial use.
- Elevation: [Terrain Tiles on AWS](https://registry.opendata.aws/terrain-tiles/), see [attribution](https://github.com/tilezen/joerd/blob/master/docs/attribution.md) or `trailfilm --credits`.

The credit is drawn into every video; keep it when you share one. The tile servers are free public services, so please do not use this tool to render in bulk.

## Limitations

- Imagery resolution is about 10 m per pixel: short walks look soft up close, long routes look best.
- GPS heights are noisy, so "climbed" may differ from what your watch says. Tracks without heights take them from the terrain, which smooths sharp peaks.
- Routes crossing the 180th meridian are not supported.
- No sound. The bundled font covers Latin, Cyrillic and Greek, not CJK.

## Licence

MIT. Video is encoded with [OpenH264](https://github.com/cisco/openh264) (BSD-2-Clause), built from source; H.264 patent terms may apply to redistributed binaries. Text uses the Ubuntu font (Ubuntu Font Licence).

All third-party notices are in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

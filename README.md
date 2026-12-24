# Rusty Pointsmith

[![Downloads](https://img.shields.io/github/downloads/ianhorn/rusty-pointsmith/total.svg)](https://github.com/ianhorn/rusty-pointsmith/releases)

A fast desktop editor for **cleaning up lidar point classifications** in large LAS/LAZ tiles.
It's built for the work that comes after automatic classification: fix the buildings, vegetation,
wires, vehicles and other classes that a classifier got wrong, then save the edits back into the file.

Written in Rust with [egui](https://github.com/emilk/egui) and [wgpu](https://wgpu.rs). It runs
natively on Windows, macOS and Linux and handles tiles of tens of millions of points.

## Features

- **Three linked views.** A 3D orbit view, a top-down Plan view, and a Profile (cross-section)
  view. Run them one at a time or as a split layout. Mouse and touchpad gestures both work.
- **Classify tools:**
  - **Line (Profile):** draw a line in a cross-section and reclassify everything above or below it.
  - **Outline, Rectangle and Circle:** select a region in any view, then apply.
  - **Brush and Stamp:** paint over points and reclassify them as you go.
  - **From / To:** each edit can be limited to certain source classes, for example non-ground only.
  - **Height limit:** an edit can also be restricted to an elevation range.
- **Respects what you see.** Hidden classes and excluded flags (overlap, withheld, synthetic,
  key-point) are never changed, and neither is anything outside the area box.
- **Area box.** Crop to a polygon, rectangle or circle with a height range. You can show what is
  inside it, outside it, or both, drag its corners in Plan or 3D, and grow or shrink it.
- **Sections.** Draw a cut in 3D or Plan, set its width, rotate it 90°, slide it, or drag it into place.
- **Reference lines.** Measure in the profile, with snapping to points.
- **Identify.** Click a point to see all of its attributes.
- **Point display.** Press R to color points by the RGB stored in the file instead of by class, W to color them by intensity (add Shift for the profile, which has its own colors),
  and E for eye-dome lighting, a depth shading that makes shapes stand out in the 3D view. Both are
  also buttons on the left.
- **Oblique viewer.** Press O to open a web viewer of oblique photos at the spot under the mouse,
  at the zoom of the current view and facing the way the 3D camera looks. Enter your viewer's link
  in the View menu first; it is a template with `{lat}`, `{lon}`, `{zoom}` and `{look}`.
- **Updates.** At startup the app asks GitHub whether there is a newer release, and shows a button
  if so. **Help > Check for updates** does it on demand; the startup check can be turned off there.
- **Coordinates under the mouse.** Every view shows X, Y, elevation and latitude/longitude.
- **Settings** (button above Help on the left, or press G or Ctrl+,). Add and recolor point classes, set the coordinate system of a
  file that lacks one, pick a background color and change the keyboard shortcuts. If you use the mouse with
  your left hand, pick **Left hand** on the Keyboard tab to move the shortcuts to the right side of the
  keyboard.
- **Several tiles at once.** Open a `.vpc` (from `terrio vpc build` or `pdal_wrench build_vpc`),
  tick the tiles to load, and edit them as one cloud; each edit is saved into its own tile. Load or unload tiles later in the Layers panel (L), where
  you can also turn on an outline and name for each tile.
- **Open by dropping.** Drag a .las, .laz or .vpc file onto the window to open it; unsaved edits are
  never discarded without asking.
- **Imagery underlay.** Supported sources are ArcGIS REST, WMS, XYZ/WMTS tiles, and GeoTIFF:
  - **GeoTIFF:** either a local file or a Cloud-Optimized GeoTIFF **streamed from a URL** with
    HTTP range requests, so only the parts you view are downloaded.
  - **Reprojection:** imagery is reprojected to the point cloud's coordinate system. Supported
    systems are Lambert Conformal Conic, Transverse Mercator/UTM, Web Mercator and geographic.
  - **Display:** drawn under or over the points in Plan, or in 3D as a flat plane or draped on
    the ground.
  - **Cache:** a per-project folder keeps downloaded imagery.
- **Surface export** (File menu). Bare earth (DEM), surface model (DSM), chosen classes or height
  above ground, for the whole tile or the area box, as a Cloud-Optimized GeoTIFF, ESRI ASCII grid,
  XYZ text, LandXML TIN or OBJ mesh.
- **Saving.**
  - **LAS:** edits are saved in place by patching only the changed class bytes.
  - **LAZ:** the file is rewritten.
  - **Save a copy:** writes the edits into a new file. Edits can be undone with Ctrl+Z.

## Install

Download the installer for your system from the
[Releases](https://github.com/ianhorn/rusty-pointsmith/releases) page:

| System | File |
| --- | --- |
| Windows | `…_x64-setup.exe` (installs for you only, no admin rights) or `…_x64_en-US.msi` (all users) |
| macOS | `….dmg`: open it and drag Rusty Pointsmith to Applications |
| Linux | `….deb` for Debian/Ubuntu, or `….AppImage` for any distribution |

Your system may warn you the first time.

- **Windows:** from 0.6.1 on, the app and installers are signed by **Richard Horn**, the legal name
  of the author, Ian Horn. SmartScreen can still say "Windows protected your PC" while a new release
  builds up a reputation. Choose **More info**, check that the publisher is Richard Horn, then
  choose **Run anyway**.
- **macOS:** the app isn't signed with a paid developer certificate. Drag it to Applications and
  open it. When macOS blocks it, go to **System Settings > Privacy & Security** and click **Open
  Anyway**. If it says the app is "damaged" (releases up to 0.1.42), run this in Terminal, then open
  it again:

  ```bash
  xattr -cr "/Applications/Rusty Pointsmith.app"
  ```

## Build and run

You need a recent stable [Rust toolchain](https://rustup.rs) (edition 2024).

```sh
cargo run --release -- path/to/tile.las
```

You can also start it without a file and use **File > Open**. Press **F1** in the app to see
all keyboard shortcuts.

On Linux, the GUI needs the usual development packages first, for example on Debian/Ubuntu:

```sh
sudo apt-get install libxkbcommon-dev libgtk-3-dev libwayland-dev
```

## Class names and colors

Rusty Pointsmith starts with the LP360 class table (ASPRS 0–18 plus the extended classes
19–35) and adds class 68, Light pole, and class 69, Construction crane. To rename or
recolor classes, or to add your own, create a `classes.csv` file. The first one found is used,
looking in this order:

1. the folder you launch from;
2. your per-user folder, which is where an installed copy should keep it:
   - Windows: `%APPDATA%\Rusty Pointsmith\classes.csv`
   - macOS: `~/Library/Application Support/Rusty-Pointsmith/classes.csv`
   - Linux: `~/.local/share/rustypointsmith/classes.csv`
3. next to the executable.

See [`classes.csv.example`](classes.csv.example) for the format.

Class numbers above 31 can only be stored in LAS 1.4 files with point format 6 or higher.

## Project layout

| Crate | Folder | What it does |
| --- | --- | --- |
| `pointsmith` | `app/` | The desktop app (egui + wgpu) |
| `pointsmith-core` | `core/` | LAS/LAZ reading and saving, class edits, sections, CRS detection |
| `pointsmith-imagery` | `imagery/` | Imagery sources, tile and COG streaming, projections, caching |

Run the tests with `cargo test --workspace`. See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

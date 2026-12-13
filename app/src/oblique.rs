//! Open an external oblique-imagery viewer (a web page) at the spot being looked at.
//!
//! The link is a template with `{lat}`, `{lon}`, `{zoom}` and `{look}` placeholders
//! (`{look}`: north, east, south or west, whichever the 3D camera faces most). Lat/lon
//! are in the point cloud's own datum (NAD83 for Kentucky, within about a metre of
//! WGS84). `{zoom}` is the web-map zoom level whose scale matches the view the
//! spot was picked in, so the viewer opens showing about the same area.

use eframe::egui;

use crate::{App, View};

/// The link used until the user sets their own (View menu). There is none unless the app
/// was built with `POINTSMITH_OBLIQUE_URL` set.
pub const DEFAULT_URL: &str = match option_env!("POINTSMITH_OBLIQUE_URL") {
    Some(url) => url,
    None => "",
};

/// Links earlier versions filled in by themselves. Saved settings holding one the user
/// never chose go back to `DEFAULT_URL`.
pub const OLD_DEFAULT_URLS: [&str; 4] = [
    "https://kygis.xyz/viewer/?zoom=17.5&ll={lat}%2C{lon}",
    "https://kygis.xyz/viewer/?zoom={zoom}&ll={lat}%2C{lon}",
    "https://kygis.xyz/viewer/?zoom={zoom}&ll={lat}%2C{lon}&pin={lat}%2C{lon}",
    "https://kygis.xyz/viewer/?zoom={zoom}&ll={lat}%2C{lon}&pin={lat}%2C{lon}&look={look}",
];

/// The compass direction (north, east, south or west) nearest to `azimuth_deg`
/// (degrees clockwise from north): oblique photos are taken looking one of those ways.
pub fn compass(azimuth_deg: f32) -> &'static str {
    ["north", "east", "south", "west"][(azimuth_deg.rem_euclid(360.0) / 90.0).round() as usize % 4]
}

/// Used for `{zoom}` when the view's scale isn't known.
const FALLBACK_ZOOM: f64 = 17.5;

/// Half the 3D camera's vertical field of view (it is 45 degrees).
const HALF_FOV_3D: f32 = 22.5 * std::f32::consts::PI / 180.0;

/// Fill `{lat}`, `{lon}` (six decimals, about 10 cm), `{zoom}` (one decimal) and `{look}`.
pub fn link(template: &str, lat: f64, lon: f64, zoom: f64, look: &str) -> String {
    template
        .replace("{lat}", &format!("{lat:.6}"))
        .replace("{lon}", &format!("{lon:.6}"))
        .replace("{zoom}", &format!("{zoom:.1}"))
        .replace("{look}", look)
}

/// The web-map zoom level (256-pixel tiles, as in Leaflet and Google Maps) at
/// which one screen pixel covers `metres_per_px` of ground at latitude `lat`.
pub fn web_zoom(metres_per_px: f64, lat: f64) -> f64 {
    const EQUATOR_M_PER_PX_AT_Z0: f64 = 156_543.033_928_041;
    let z = (EQUATOR_M_PER_PX_AT_Z0 * lat.to_radians().cos() / metres_per_px.max(1e-6)).log2();
    z.clamp(1.0, 22.0)
}

/// A spot to open, in the cloud's local coordinates, with the scale of the view
/// it came from (projection units per screen pixel).
#[derive(Clone, Copy)]
pub(crate) struct Spot {
    pub xy: [f32; 2],
    pub units_per_px: Option<f32>,
    pub view: View,
}

impl App {
    /// The ground covered by one screen pixel in `view`, in projection units,
    /// for a pane `height` points tall.
    fn units_per_px(&self, view: View, height: f32) -> Option<f32> {
        if height < 1.0 {
            return None;
        }
        Some(match view {
            View::Scene => 2.0 * self.camera.distance * HALF_FOV_3D.tan() / height,
            View::Plan => 2.0 * self.plan_cam.half_h / height,
            View::Profile => 2.0 * self.profile.as_ref()?.cam.half_h / height,
        })
    }

    /// The spot under `pos` in a pane: the visible point under the cursor in 3D
    /// (else the orbit centre), the map position in Plan, and the position along
    /// the cut in the Profile.
    pub(crate) fn oblique_spot_at(
        &self,
        view: View,
        pos: egui::Pos2,
        rect: egui::Rect,
    ) -> Option<Spot> {
        let xy = match view {
            View::Scene => self
                .pick(pos, rect)
                .map_or([self.camera.target[0], self.camera.target[1]], |p| {
                    [p[0], p[1]]
                }),
            View::Plan => self.plan_cam.screen_to_world(pos, rect),
            View::Profile => {
                let p = self.profile.as_ref()?;
                self.along_cut(p.cam.screen_to_world(pos, rect)[0])?
            }
        };
        Some(Spot {
            xy,
            units_per_px: self.units_per_px(view, rect.height()),
            view,
        })
    }

    /// The middle of the active view, used when the mouse isn't over a pane.
    pub(crate) fn oblique_view_center(&self) -> Option<Spot> {
        let xy = match self.view {
            View::Scene => [self.camera.target[0], self.camera.target[1]],
            View::Plan => self.plan_cam.center,
            View::Profile => self.along_cut(self.profile.as_ref()?.cam.center[0])?,
        };
        Some(self.spot_in_active_view(xy))
    }

    /// `xy` with the scale of the active view as last drawn.
    pub(crate) fn spot_in_active_view(&self, xy: [f32; 2]) -> Spot {
        let h = self.pane_heights[crate::view_slot(self.view)];
        Spot {
            xy,
            units_per_px: self.units_per_px(self.view, h),
            view: self.view,
        }
    }

    /// The map position `s` along the profile's cut (clamped to the cut).
    fn along_cut(&self, s: f32) -> Option<[f32; 2]> {
        let (a, b, _) = self.profile.as_ref()?.key;
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2))
            .sqrt()
            .max(1e-6);
        let s = s.clamp(0.0, len);
        Some([
            a[0] + (b[0] - a[0]) * s / len,
            a[1] + (b[1] - a[1]) * s / len,
        ])
    }

    /// Open the viewer at `spot` in the web browser.
    pub(crate) fn open_oblique(&mut self, spot: Spot) {
        let Some(cloud) = &self.cloud else { return };
        if self.oblique_url.trim().is_empty() {
            self.status = "No oblique viewer link yet: enter yours in the View menu".into();
            return;
        }
        let Some(proj) = self.imagery.projection() else {
            self.status =
                "Can't open the oblique viewer: the file's coordinate system is unknown".into();
            return;
        };
        let (x, y) = (
            cloud.origin[0] + spot.xy[0] as f64,
            cloud.origin[1] + spot.xy[1] as f64,
        );
        let (lon, lat) = proj.to_lonlat(x, y);
        let zoom = spot.units_per_px.map_or(FALLBACK_ZOOM, |u| {
            web_zoom(u as f64 * proj.unit_metres(), lat)
        });
        // The photo faces the way the 3D camera looks (forward is (-sin yaw, cos yaw),
        // so its azimuth is -yaw); the Plan view is north-up.
        let look = match spot.view {
            View::Plan => "north",
            View::Scene | View::Profile => compass(-self.camera.yaw.to_degrees()),
        };
        let url = link(&self.oblique_url, lat, lon, zoom, look);
        if std::env::var("LIDAR_OBLIQUE_DRY").is_ok() {
            self.status = format!("(dry run) {url}");
            return;
        }
        self.status = match open_in_browser(&url) {
            Ok(()) => format!("Opened the oblique viewer at {lat:.6}, {lon:.6}, zoom {zoom:.1}"),
            Err(e) => format!("Could not open the browser ({e}). Link: {url}"),
        };
    }
}

/// Open `url` in the default browser.
///
/// On Windows this hands the link to the shell, like clicking it in a document.
/// (The `webbrowser` crate, which egui uses too, instead reads the browser's
/// command line from the registry; for browsers installed as Store apps, such as
/// DuckDuckGo, that command has no place for the link, so the browser opened blank.)
#[cfg(windows)]
pub(crate) fn open_in_browser(url: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success; smaller ones are error codes.
    if r as isize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "Windows error {}",
            r as isize
        )))
    }
}

#[cfg(not(windows))]
pub(crate) fn open_in_browser(url: &str) -> std::io::Result<()> {
    webbrowser::open(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_the_template() {
        assert_eq!(
            link(
                "https://example.com/?zoom={zoom}&ll={lat}%2C{lon}&look={look}",
                38.1133571,
                -84.5821394,
                17.54,
                "east"
            ),
            "https://example.com/?zoom=17.5&ll=38.113357%2C-84.582139&look=east"
        );
    }

    #[test]
    fn nearest_compass_direction() {
        assert_eq!(compass(0.0), "north");
        assert_eq!(compass(44.0), "north");
        assert_eq!(compass(46.0), "east");
        assert_eq!(compass(180.0), "south");
        assert_eq!(compass(-90.0), "west");
        assert_eq!(compass(350.0), "north");
        assert_eq!(compass(-460.0), "west"); // = 260
    }

    #[test]
    fn zoom_matches_ground_resolution() {
        // At the equator, zoom 0 is 156543 m/px and each level halves it.
        assert!((web_zoom(156_543.033_928, 0.0) - 1.0).abs() < 1e-6); // clamped to 1
        assert!((web_zoom(156_543.033_928 / 2f64.powi(18), 0.0) - 18.0).abs() < 1e-6);
        // Further north a map pixel covers less ground, so the same view is a lower zoom (cos 60 = 0.5).
        assert!((web_zoom(156_543.033_928 / 2f64.powi(17), 60.0) - 16.0).abs() < 1e-6);
        // Very close views stop at 22.
        assert_eq!(web_zoom(0.0001, 38.0), 22.0);
    }

    #[test]
    fn ky_state_plane_to_lat_lon() {
        // The KY single-zone origin (false easting/northing) is at 36.3333 N, 85.75 W.
        let p = pointsmith_imagery::Projection::from_epsg(3089).unwrap();
        let (lon, lat) = p.to_lonlat(4921250.0, 3280833.3333);
        assert!(
            (lat - 36.333333).abs() < 1e-5 && (lon + 85.75).abs() < 1e-5,
            "{lat} {lon}"
        );
    }
}

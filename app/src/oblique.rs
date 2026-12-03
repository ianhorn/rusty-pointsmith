//! Open an external oblique-imagery viewer (a web page) at the spot being looked at.
//!
//! The link is a template with `{lat}` and `{lon}` placeholders, filled with the
//! WGS84-ish latitude/longitude of the chosen spot (the point cloud's own datum,
//! NAD83 for Kentucky, which is within about a metre of WGS84).

use eframe::egui;

use crate::{App, View};

/// The link used until the user sets their own (View menu).
pub const DEFAULT_URL: &str = "https://kygis.xyz/viewer/?zoom=17.5&ll={lat}%2C{lon}";

/// Fill `{lat}` and `{lon}` (six decimals, about 10 cm).
pub fn link(template: &str, lat: f64, lon: f64) -> String {
    template.replace("{lat}", &format!("{lat:.6}")).replace("{lon}", &format!("{lon:.6}"))
}

impl App {
    /// The spot under `pos` in a pane, in the cloud's local coordinates:
    /// the visible point under the cursor in 3D (else the orbit centre), the map
    /// position in Plan, and the position along the cut in the Profile.
    pub(crate) fn oblique_spot_at(&self, view: View, pos: egui::Pos2, rect: egui::Rect) -> Option<[f32; 2]> {
        match view {
            View::Scene => {
                Some(self.pick(pos, rect).map_or([self.camera.target[0], self.camera.target[1]], |p| [p[0], p[1]]))
            }
            View::Plan => Some(self.plan_cam.screen_to_world(pos, rect)),
            View::Profile => {
                let p = self.profile.as_ref()?;
                let (a, b, _) = p.key;
                let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt().max(1e-6);
                let s = p.cam.screen_to_world(pos, rect)[0].clamp(0.0, len);
                Some([a[0] + (b[0] - a[0]) * s / len, a[1] + (b[1] - a[1]) * s / len])
            }
        }
    }

    /// The middle of the active view, used when the mouse isn't over a pane.
    pub(crate) fn oblique_view_center(&self) -> Option<[f32; 2]> {
        match self.view {
            View::Scene => Some([self.camera.target[0], self.camera.target[1]]),
            View::Plan => Some(self.plan_cam.center),
            View::Profile => {
                let p = self.profile.as_ref()?;
                let (a, b, _) = p.key;
                let s = p.cam.center[0];
                let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt().max(1e-6);
                let s = s.clamp(0.0, len);
                Some([a[0] + (b[0] - a[0]) * s / len, a[1] + (b[1] - a[1]) * s / len])
            }
        }
    }

    /// Open the viewer at `local` (cloud-local x, y) in the web browser.
    pub(crate) fn open_oblique(&mut self, ctx: &egui::Context, local: [f32; 2]) {
        let Some(cloud) = &self.cloud else { return };
        let Some(proj) = self.imagery.projection() else {
            self.status = "Can't open the oblique viewer: the file's coordinate system is unknown".into();
            return;
        };
        let (x, y) = (cloud.origin[0] + local[0] as f64, cloud.origin[1] + local[1] as f64);
        let (lon, lat) = proj.to_lonlat(x, y);
        let url = link(&self.oblique_url, lat, lon);
        ctx.open_url(egui::OpenUrl::new_tab(&url));
        self.status = format!("Opened the oblique viewer at {lat:.6}, {lon:.6}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_the_template() {
        assert_eq!(
            link(DEFAULT_URL, 38.1133571, -84.5821394),
            "https://kygis.xyz/viewer/?zoom=17.5&ll=38.113357%2C-84.582139"
        );
    }

    #[test]
    fn ky_state_plane_to_lat_lon() {
        // The KY single-zone origin (false easting/northing) is at 36.3333 N, 85.75 W.
        let p = pointsmith_imagery::Projection::from_epsg(3089).unwrap();
        let (lon, lat) = p.to_lonlat(4921250.0, 3280833.3333);
        assert!((lat - 36.333333).abs() < 1e-5 && (lon + 85.75).abs() < 1e-5, "{lat} {lon}");
    }
}

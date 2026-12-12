//! Map projections, enough to put web-map tiles onto a point cloud's own
//! coordinate system: Lambert Conformal Conic (most US state planes) and
//! Transverse Mercator (UTM and many other zones), read from the file's WKT.

use std::f64::consts::PI;

#[derive(Clone, Debug)]
enum Kind {
    Lcc {
        lon0: f64,
        n: f64,
        a_f: f64,
        r0: f64,
    },
    Tm {
        lon0: f64,
        k0: f64,
        m0: f64,
    },
}

/// A projected coordinate system on an ellipsoid.
#[derive(Clone, Debug)]
pub struct Projection {
    kind: Kind,
    a: f64,
    e2: f64,
    /// Metres per coordinate unit (0.3048006... for US survey feet).
    unit: f64,
    /// False easting / northing in metres.
    fe: f64,
    fnorth: f64,
}

/// `PARAMETER["name",value]` lookup, case-insensitive, searching after `from`.
fn param(wkt: &str, name: &str, from: usize) -> Option<f64> {
    let lower = wkt.to_ascii_lowercase();
    let key = format!("parameter[\"{}\",", name.to_ascii_lowercase());
    let i = lower[from..].find(&key)? + from + key.len();
    let tail = &wkt[i..];
    let end = tail.find(|c: char| {
        c != '-' && c != '+' && c != '.' && c != 'e' && c != 'E' && !c.is_ascii_digit()
    })?;
    tail[..end].parse().ok()
}

impl Projection {
    /// Parse a WKT1 `PROJCS` (alone or inside a `COMPD_CS`). `None` if the
    /// projection is not one of the supported kinds.
    pub fn from_wkt(wkt: &str) -> Option<Self> {
        let lower = wkt.to_ascii_lowercase();
        let proj_at = lower.find("projection[\"")?;
        let name_start = proj_at + "projection[\"".len();
        let name_end = lower[name_start..].find('"')? + name_start;
        let name = lower[name_start..name_end].replace(' ', "_");

        // Ellipsoid: SPHEROID["name",a,1/f,...]
        let (mut a, mut inv_f) = (6378137.0, 298.257222101);
        if let Some(s) = lower.find("spheroid[\"") {
            let rest = &wkt[s..];
            let nums: Vec<f64> = rest
                .split(',')
                .skip(1)
                .take(2)
                .filter_map(|t| {
                    t.trim_end_matches(|c: char| !c.is_ascii_digit())
                        .trim()
                        .parse()
                        .ok()
                })
                .collect();
            if nums.len() == 2 {
                a = nums[0];
                inv_f = nums[1];
            }
        }
        let f = if inv_f > 0.0 { 1.0 / inv_f } else { 0.0 };
        let e2 = f * (2.0 - f);

        // Linear unit: the first UNIT after the PROJECTION keyword.
        let unit = {
            let after = &wkt[proj_at..];
            let u = after.to_ascii_lowercase().find("unit[\"")?;
            let rest = &after[u..];
            let comma = rest.find("\",")? + 2;
            let tail = &rest[comma..];
            let end = tail.find(|c: char| c != '.' && !c.is_ascii_digit())?;
            tail[..end].parse::<f64>().ok()?
        };

        let lat0 = param(wkt, "latitude_of_origin", proj_at)
            .unwrap_or(0.0)
            .to_radians();
        let lon0 = param(wkt, "central_meridian", proj_at)
            .unwrap_or(0.0)
            .to_radians();
        let fe = param(wkt, "false_easting", proj_at).unwrap_or(0.0) * unit;
        let fnorth = param(wkt, "false_northing", proj_at).unwrap_or(0.0) * unit;

        let kind = if name.contains("lambert_conformal_conic") {
            let p1 = param(wkt, "standard_parallel_1", proj_at)
                .map(f64::to_radians)
                .unwrap_or(lat0);
            let p2 = param(wkt, "standard_parallel_2", proj_at)
                .map(f64::to_radians)
                .unwrap_or(p1);
            let e = e2.sqrt();
            let m = |p: f64| p.cos() / (1.0 - e2 * p.sin().powi(2)).sqrt();
            let t = |p: f64| {
                (PI / 4.0 - p / 2.0).tan()
                    / ((1.0 - e * p.sin()) / (1.0 + e * p.sin())).powf(e / 2.0)
            };
            let n = if (p1 - p2).abs() < 1e-10 {
                p1.sin()
            } else {
                (m(p1).ln() - m(p2).ln()) / (t(p1).ln() - t(p2).ln())
            };
            let f_const = m(p1) / (n * t(p1).powf(n));
            let a_f = a * f_const;
            let r0 = a_f * t(lat0).powf(n);
            Kind::Lcc { lon0, n, a_f, r0 }
        } else if name.contains("transverse_mercator") {
            let k0 = param(wkt, "scale_factor", proj_at).unwrap_or(1.0);
            Kind::Tm {
                lon0,
                k0,
                m0: meridian_arc(a, e2, lat0),
            }
        } else {
            return None;
        };
        Some(Self {
            kind,
            a,
            e2,
            unit,
            fe,
            fnorth,
        })
    }

    /// A UTM zone (1-60) on the WGS 84 ellipsoid (NAD83 differs by a fraction of a millimetre).
    pub fn utm(zone: u8, north: bool) -> Self {
        let a = 6378137.0;
        let f = 1.0 / 298.257223563;
        let e2 = f * (2.0 - f);
        Self {
            kind: Kind::Tm {
                lon0: (6.0 * zone as f64 - 183.0).to_radians(),
                k0: 0.9996,
                m0: 0.0,
            },
            a,
            e2,
            unit: 1.0,
            fe: 500_000.0,
            fnorth: if north { 0.0 } else { 10_000_000.0 },
        }
    }

    /// Built-in definitions for a few common codes, for files that give only an EPSG number.
    pub fn from_epsg(code: u32) -> Option<Self> {
        let ky = |unit: &str, fe: &str, fnorth: &str| {
            Self::from_wkt(&format!(
                "PROJCS[\"KY\",GEOGCS[\"NAD83\",DATUM[\"NAD83\",SPHEROID[\"GRS 1980\",6378137,298.257222101]],\
                 UNIT[\"degree\",0.0174532925199433]],PROJECTION[\"Lambert_Conformal_Conic_2SP\"],\
                 PARAMETER[\"standard_parallel_1\",37.0833333333333],PARAMETER[\"standard_parallel_2\",38.6666666666667],\
                 PARAMETER[\"latitude_of_origin\",36.3333333333333],PARAMETER[\"central_meridian\",-85.75],\
                 PARAMETER[\"false_easting\",{fe}],PARAMETER[\"false_northing\",{fnorth}],UNIT[{unit}]]"
            ))
        };
        match code {
            // NAD83 / Kentucky Single Zone (metres, then US survey feet).
            3088 => ky("\"metre\",1", "1500000", "1000000"),
            3089 | 6473 => ky(
                "\"US survey foot\",0.304800609601219",
                "4921250",
                "3280833.33333333",
            ),
            // UTM zones: WGS 84 north / south, and NAD83 north.
            32601..=32660 => Some(Self::utm((code - 32600) as u8, true)),
            32701..=32760 => Some(Self::utm((code - 32700) as u8, false)),
            26901..=26923 => Some(Self::utm((code - 26900) as u8, true)),
            _ => None,
        }
    }

    /// Projected coordinates (in this system's units) to `(longitude, latitude)` in degrees.
    pub fn to_lonlat(&self, x: f64, y: f64) -> (f64, f64) {
        let e2 = self.e2;
        let e = e2.sqrt();
        let (xm, ym) = (x * self.unit - self.fe, y * self.unit - self.fnorth);
        match self.kind {
            Kind::Lcc { lon0, n, a_f, r0 } => {
                let theta = (n.signum() * xm).atan2(n.signum() * (r0 - ym));
                let r = n.signum() * (xm * xm + (r0 - ym).powi(2)).sqrt();
                let t = (r / a_f).powf(1.0 / n);
                let mut phi = PI / 2.0 - 2.0 * t.atan();
                for _ in 0..8 {
                    let s = e * phi.sin();
                    phi = PI / 2.0 - 2.0 * (t * ((1.0 - s) / (1.0 + s)).powf(e / 2.0)).atan();
                }
                ((theta / n + lon0).to_degrees(), phi.to_degrees())
            }
            Kind::Tm { lon0, k0, m0 } => {
                let a = self.a;
                let ep2 = e2 / (1.0 - e2);
                let m = m0 + ym / k0;
                let mu =
                    m / (a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0));
                let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
                let phi1 = mu
                    + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
                    + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
                    + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
                    + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
                let (s1, c1) = phi1.sin_cos();
                let c = ep2 * c1 * c1;
                let t = phi1.tan().powi(2);
                let n1 = a / (1.0 - e2 * s1 * s1).sqrt();
                let r1 = a * (1.0 - e2) / (1.0 - e2 * s1 * s1).powf(1.5);
                let d = xm / (n1 * k0);
                let phi = phi1
                    - (n1 * phi1.tan() / r1)
                        * (d * d / 2.0
                            - (5.0 + 3.0 * t + 10.0 * c - 4.0 * c * c - 9.0 * ep2) * d.powi(4)
                                / 24.0
                            + (61.0 + 90.0 * t + 298.0 * c + 45.0 * t * t
                                - 252.0 * ep2
                                - 3.0 * c * c)
                                * d.powi(6)
                                / 720.0);
                let lam = lon0
                    + (d - (1.0 + 2.0 * t + c) * d.powi(3) / 6.0
                        + (5.0 - 2.0 * c + 28.0 * t - 3.0 * c * c + 8.0 * ep2 + 24.0 * t * t)
                            * d.powi(5)
                            / 120.0)
                        / c1;
                (lam.to_degrees(), phi.to_degrees())
            }
        }
    }

    /// `(longitude, latitude)` in degrees to projected coordinates in this system's units.
    pub fn from_lonlat(&self, lon: f64, lat: f64) -> (f64, f64) {
        let e2 = self.e2;
        let e = e2.sqrt();
        let (lam, phi) = (lon.to_radians(), lat.to_radians());
        let (xm, ym) = match self.kind {
            Kind::Lcc { lon0, n, a_f, r0 } => {
                let s = e * phi.sin();
                let t = (PI / 4.0 - phi / 2.0).tan() / ((1.0 - s) / (1.0 + s)).powf(e / 2.0);
                let r = a_f * t.powf(n);
                let theta = n * (lam - lon0);
                (r * theta.sin(), r0 - r * theta.cos())
            }
            Kind::Tm { lon0, k0, m0 } => {
                let a = self.a;
                let ep2 = e2 / (1.0 - e2);
                let (s, c0) = phi.sin_cos();
                let n1 = a / (1.0 - e2 * s * s).sqrt();
                let t = phi.tan().powi(2);
                let c = ep2 * c0 * c0;
                let aa = (lam - lon0) * c0;
                let m = meridian_arc(a, e2, phi);
                let x = k0
                    * n1
                    * (aa
                        + (1.0 - t + c) * aa.powi(3) / 6.0
                        + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * aa.powi(5) / 120.0);
                let y = k0
                    * (m - m0
                        + n1 * phi.tan()
                            * (aa * aa / 2.0
                                + (5.0 - t + 9.0 * c + 4.0 * c * c) * aa.powi(4) / 24.0
                                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2)
                                    * aa.powi(6)
                                    / 720.0));
                (x, y)
            }
        };
        ((xm + self.fe) / self.unit, (ym + self.fnorth) / self.unit)
    }

    /// Metres per coordinate unit.
    pub fn unit_metres(&self) -> f64 {
        self.unit
    }
}

/// Distance along the meridian from the equator to latitude `phi`.
fn meridian_arc(a: f64, e2: f64, phi: f64) -> f64 {
    a * ((1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0) * phi
        - (3.0 * e2 / 8.0 + 3.0 * e2 * e2 / 32.0 + 45.0 * e2.powi(3) / 1024.0) * (2.0 * phi).sin()
        + (15.0 * e2 * e2 / 256.0 + 45.0 * e2.powi(3) / 1024.0) * (4.0 * phi).sin()
        - (35.0 * e2.powi(3) / 3072.0) * (6.0 * phi).sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KY_WKT: &str = r#"PROJCS["NAD83 / Kentucky Single Zone (ftUS)",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101,AUTHORITY["EPSG","7019"]],AUTHORITY["EPSG","6269"]],PRIMEM["Greenwich",0,AUTHORITY["EPSG","8901"]],UNIT["degree",0.0174532925199433,AUTHORITY["EPSG","9122"]],AUTHORITY["EPSG","4269"]],PROJECTION["Lambert_Conformal_Conic_2SP"],PARAMETER["standard_parallel_1",37.0833333333333],PARAMETER["standard_parallel_2",38.6666666666667],PARAMETER["latitude_of_origin",36.3333333333333],PARAMETER["central_meridian",-85.75],PARAMETER["false_easting",4921250],PARAMETER["false_northing",3280833.33333333],UNIT["US survey foot",0.304800609601219,AUTHORITY["EPSG","9003"]],AUTHORITY["EPSG","3089"]]"#;

    #[test]
    fn kentucky_origin_maps_to_false_origin() {
        let p = Projection::from_wkt(KY_WKT).unwrap();
        let (x, y) = p.from_lonlat(-85.75, 36.3333333333333);
        assert!((x - 4921250.0).abs() < 0.01, "x = {x}");
        assert!((y - 3280833.3333).abs() < 0.01, "y = {y}");
    }

    #[test]
    fn kentucky_tile_lands_near_lexington() {
        // The centre of one of the sample tiles, in feet.
        let p = Projection::from_wkt(KY_WKT).unwrap();
        let (lon, lat) = p.to_lonlat(5277500.0, 3907500.0);
        assert!(
            (lon + 84.5).abs() < 0.3 && (lat - 38.05).abs() < 0.3,
            "{lon} {lat}"
        );
    }

    #[test]
    fn lcc_round_trip_and_builtin_matches_wkt() {
        let p = Projection::from_wkt(KY_WKT).unwrap();
        let b = Projection::from_epsg(3089).unwrap();
        for (lon, lat) in [(-84.5, 38.05), (-88.0, 37.0), (-82.0, 39.0)] {
            let (x, y) = p.from_lonlat(lon, lat);
            let (lon2, lat2) = p.to_lonlat(x, y);
            assert!((lon - lon2).abs() < 1e-9 && (lat - lat2).abs() < 1e-9);
            let (xb, yb) = b.from_lonlat(lon, lat);
            assert!((x - xb).abs() < 0.01 && (y - yb).abs() < 0.01);
        }
    }

    #[test]
    fn transverse_mercator_known_values_and_round_trip() {
        // UTM zone 31N (central meridian 3 E): 45 N on the central meridian is
        // at northing 4,982,950.4 m, easting 500,000 m.
        let wkt = r#"PROJCS["WGS 84 / UTM zone 31N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",3],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let p = Projection::from_wkt(wkt).unwrap();
        let (x, y) = p.from_lonlat(3.0, 45.0);
        assert!((x - 500000.0).abs() < 0.01, "x = {x}");
        assert!((y - 4982950.4).abs() < 0.1, "y = {y}");
        for (lon, lat) in [(2.0, 44.0), (4.5, 48.0), (3.5, 10.0)] {
            let (x, y) = p.from_lonlat(lon, lat);
            let (lon2, lat2) = p.to_lonlat(x, y);
            assert!(
                (lon - lon2).abs() < 1e-8 && (lat - lat2).abs() < 1e-8,
                "{lon},{lat} -> {lon2},{lat2}"
            );
        }
    }

    #[test]
    fn utm_from_epsg_matches_the_wkt_version() {
        let p = Projection::from_epsg(32631).unwrap();
        let (x, y) = p.from_lonlat(3.0, 45.0);
        assert!(
            (x - 500000.0).abs() < 0.01 && (y - 4982950.4).abs() < 0.1,
            "{x} {y}"
        );
        // Southern zones carry the 10,000,000 m false northing.
        let s = Projection::from_epsg(32731).unwrap();
        let (_, ys) = s.from_lonlat(3.0, -45.0);
        assert!((ys - (10_000_000.0 - 4982950.4)).abs() < 0.1, "{ys}");
        assert!(Projection::from_epsg(26916).is_some());
    }

    #[test]
    fn unsupported_projections_are_rejected() {
        let wkt = r#"PROJCS["x",GEOGCS["g",DATUM["d",SPHEROID["s",6378137,298.257]],UNIT["degree",0.0174]],PROJECTION["Albers_Conic_Equal_Area"],UNIT["metre",1]]"#;
        assert!(Projection::from_wkt(wkt).is_none());
        assert!(Projection::from_epsg(9999).is_none());
    }
}

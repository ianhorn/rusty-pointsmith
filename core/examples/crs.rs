fn main() {
    for path in std::env::args().skip(1) {
        let r = las::Reader::from_path(&path).unwrap();
        let h = r.header();
        println!("{path}");
        let b = h.bounds();
        println!(
            "  bounds x {:.1}..{:.1}  y {:.1}..{:.1}  z {:.1}..{:.1}",
            b.min.x, b.max.x, b.min.y, b.max.y, b.min.z, b.max.z
        );
        match h.get_wkt_crs_bytes() {
            Some(w) => println!(
                "  WKT: {}",
                String::from_utf8_lossy(w)
                    .chars()
                    .take(300)
                    .collect::<String>()
            ),
            None => println!("  no WKT"),
        }
        match h.get_geotiff_crs() {
            Ok(Some(g)) => println!(
                "  GeoTIFF: projected={:?} geodetic={:?} vertical={:?}",
                g.get_projected_crs_geo_key_value(),
                g.get_geodetic_crs_geo_key_value(),
                g.get_vertical_crs_geo_key_value()
            ),
            Ok(None) => println!("  no GeoTIFF keys"),
            Err(e) => println!("  GeoTIFF error: {e}"),
        }
    }
}

//! Pulling the projected-CRS EPSG code out of LAS header records.

/// The EPSG code of the projected CRS in a WKT string (WKT1 `PROJCS` with a
/// top-level `AUTHORITY`, or WKT2 `PROJCRS` with a top-level `ID`). Codes
/// belonging to nested items (datum, ellipsoid, units) are ignored.
pub fn epsg_from_wkt(wkt: &str) -> Option<u32> {
    top_level_code(
        wkt,
        [
            ("PROJCS[", "AUTHORITY[\"EPSG\","),
            ("PROJCRS[", "ID[\"EPSG\","),
        ],
    )
}

/// The EPSG code of the height system in a WKT string (WKT1 `VERT_CS` or WKT2
/// `VERTCRS`), as found in compound coordinate systems.
pub fn vertical_epsg_from_wkt(wkt: &str) -> Option<u32> {
    top_level_code(
        wkt,
        [
            ("VERT_CS[", "AUTHORITY[\"EPSG\","),
            ("VERTCRS[", "ID[\"EPSG\","),
        ],
    )
}

/// The `EPSG` code given directly by the first of these elements present (not by
/// anything nested in it).
fn top_level_code(wkt: &str, elements: [(&str, &str); 2]) -> Option<u32> {
    for (opener, tag) in elements {
        let Some(start) = wkt.find(opener) else {
            continue;
        };
        let bytes = wkt.as_bytes();
        let mut depth = 0i32;
        let mut in_quote = false;
        let mut i = start + opener.len() - 1; // at the opening '['
        while i < bytes.len() {
            let c = bytes[i];
            if c == b'"' {
                in_quote = !in_quote;
            } else if !in_quote {
                match c {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    // Direct children of the PROJCS/PROJCRS are at depth 1.
                    b'A' | b'I' if depth == 1 && wkt[i..].starts_with(tag) => {
                        let digits: String = wkt[i + tag.len()..]
                            .trim_start_matches('"')
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if let Ok(n) = digits.parse() {
                            return Some(n);
                        }
                    }
                    _ => {}
                }
            }
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wkt1_projected_code_not_nested_ones() {
        let wkt = r#"PROJCS["NAD83 / Kentucky Single Zone (ftUS)",GEOGCS["NAD83",DATUM["NAD83",SPHEROID["GRS 1980",6378137,298.257222101,AUTHORITY["EPSG","7019"]],AUTHORITY["EPSG","6269"]],PRIMEM["Greenwich",0,AUTHORITY["EPSG","8901"]],UNIT["degree",0.0174532925199433,AUTHORITY["EPSG","9122"]],AUTHORITY["EPSG","4269"]],PROJECTION["Lambert_Conformal_Conic_2SP"],PARAMETER["standard_parallel_1",37.0833333333333],UNIT["US survey foot",0.304800609601219,AUTHORITY["EPSG","9003"]],AUTHORITY["EPSG","3089"]]"#;
        assert_eq!(epsg_from_wkt(wkt), Some(3089));
    }

    #[test]
    fn compound_crs_uses_the_projected_part() {
        let wkt = r#"COMPD_CS["NAD83(2011) / Kentucky Single Zone (ftUS) + NAVD88",PROJCS["NAD83(2011) / Kentucky Single Zone (ftUS)",GEOGCS["NAD83(2011)",AUTHORITY["EPSG","6318"]],UNIT["US survey foot",0.3048,AUTHORITY["EPSG","9003"]],AUTHORITY["EPSG","6473"]],VERT_CS["NAVD88",AUTHORITY["EPSG","6360"]],AUTHORITY["EPSG","6473+6360"]]"#;
        assert_eq!(epsg_from_wkt(wkt), Some(6473));
        assert_eq!(vertical_epsg_from_wkt(wkt), Some(6360));
        assert_eq!(
            vertical_epsg_from_wkt(r#"PROJCS["p",AUTHORITY["EPSG","3089"]]"#),
            None
        );
    }

    #[test]
    fn wkt2_and_missing() {
        let wkt = r#"PROJCRS["NAD83 / UTM zone 16N",BASEGEOGCRS["NAD83",ID["EPSG",4269]],CS[Cartesian,2],ID["EPSG",26916]]"#;
        assert_eq!(epsg_from_wkt(wkt), Some(26916));
        assert_eq!(epsg_from_wkt("GEOGCS[\"x\"]"), None);
        assert_eq!(
            epsg_from_wkt(r#"PROJCS["unnamed",GEOGCS["g",AUTHORITY["EPSG","4326"]]]"#),
            None
        );
    }
}

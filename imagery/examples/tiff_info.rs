//! Print what the GeoTIFF reader will see in a file (read only).
//!   cargo run --release -p pointsmith-imagery --example tiff_info -- FILE.tif ...
use std::fs::File;
use std::io::BufReader;

use tiff::decoder::Decoder;
use tiff::tags::Tag;

fn main() {
    for path in std::env::args().skip(1) {
        println!("{path}");
        let f = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                println!("  cannot open: {e}");
                continue;
            }
        };
        let mut d = match Decoder::new(BufReader::new(f)) {
            Ok(d) => d,
            Err(e) => {
                println!("  not readable as TIFF: {e}");
                continue;
            }
        };
        let (w, h) = d.dimensions().unwrap();
        println!(
            "  {w} x {h} px, {:?}, chunks {:?} of {:?}",
            d.colortype().unwrap(),
            d.get_chunk_type(),
            d.chunk_dimensions()
        );
        println!(
            "  pixel scale   {:?}",
            d.get_tag_f64_vec(Tag::ModelPixelScaleTag).ok()
        );
        println!(
            "  tiepoint      {:?}",
            d.get_tag_f64_vec(Tag::ModelTiepointTag).ok()
        );
        println!(
            "  transformation {:?}",
            d.get_tag_f64_vec(Tag::ModelTransformationTag).ok()
        );
        println!(
            "  geokeys       {:?}",
            d.get_tag_u16_vec(Tag::GeoKeyDirectoryTag).ok()
        );
        println!(
            "  nodata        {:?}",
            d.get_tag_ascii_string(Tag::GdalNodata).ok()
        );
        let mut n = 1;
        while d.more_images() {
            d.next_image().unwrap();
            n += 1;
        }
        println!("  {n} image(s) (overviews included)");
    }
}

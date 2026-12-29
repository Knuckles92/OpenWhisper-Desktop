//! System shaping for text outside the built-in PDF fonts. Each PDF character
//! paints the outlines of one shaped cluster. Its Unicode map stores the source
//! text, including ligatures and combining marks, independently of glyph IDs.
use super::{PdfFont, encode_pdf_metadata_string};
use crate::error::{Result, WalkthroughError};
use cosmic_text::{
    Attrs, Buffer, CacheKey, Command, Family, FontSystem, LayoutGlyph, LayoutRun, Metrics, Shaping,
    SwashCache, SwashContent, Weight,
};
use flate2::{Compression, write::ZlibEncoder};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::{LazyLock, Mutex};

// Discovery takes time on machines with lots of fonts. Only initialize for
// multilingual exports, then reuse the installed font database across guides.
static FONTS: LazyLock<Mutex<FontSystem>> = LazyLock::new(|| Mutex::new(FontSystem::new()));
const PER_FACE: usize = 100; // Maximum entries per beginbfchar block
const EM: f32 = 1000.0;

#[derive(Hash, PartialEq, Eq)]
struct Cluster {
    text: String,
    width: i32,
    shapes: Vec<(CacheKey, i32, i32)>,
}

#[derive(Default)]
pub(super) struct Subset {
    indices: HashMap<Cluster, usize>,
    glyphs: Vec<Glyph>,
    cache: Option<SwashCache>,
    pub family: String,
}

struct Glyph {
    text: String,
    width: i32,
    program: Vec<u8>,
}

pub(super) struct Row {
    text: String,
    positions: Vec<(usize, f64, f64)>,
}

impl Row {
    pub fn paint(
        &self,
        stream: &mut String,
        x: f64,
        y: f64,
        size: f64,
        (r, g, b): (f64, f64, f64),
    ) {
        // ActualText helps readers preserve logical order for bidirectional
        // text. ToUnicode also works for readers that ignore marked content.
        let original = encode_pdf_metadata_string(&self.text);
        let _ = writeln!(
            stream,
            "/Span << /ActualText {original} >> BDC\nBT {r:.3} {g:.3} {b:.3} rg"
        );
        let mut previous = None;
        let mut next = 0.0;
        for &(id, left, advance) in &self.positions {
            let face = id / PER_FACE;
            if previous != Some(face) || (next - left).abs() > 0.02 {
                if previous.is_some() {
                    stream.push_str("> Tj\n");
                }
                if previous != Some(face) {
                    let _ = writeln!(stream, "/U{face} {size:.2} Tf");
                }
                let _ = write!(stream, "1 0 0 1 {:.3} {y:.3} Tm <", x + left);
                previous = Some(face);
                next = left;
            }
            let _ = write!(stream, "{:02X}", 1 + id % PER_FACE);
            next += advance;
        }
        if previous.is_some() {
            stream.push_str("> Tj\n");
        }
        stream.push_str("ET\nEMC\n");
    }
}

impl Subset {
    pub fn layout(&mut self, text: &str, width: f64, size: f64, font: PdfFont) -> Result<Vec<Row>> {
        let mut fonts = FONTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let family = if matches!(font, PdfFont::Mono) {
            Family::Monospace
        } else if !self.family.is_empty() {
            Family::Name(&self.family)
        } else if cfg!(windows) {
            Family::Name("Segoe UI")
        } else {
            Family::SansSerif
        };
        let attrs = Attrs::new()
            .family(family)
            .weight(if matches!(font, PdfFont::Bold) {
                Weight::BOLD
            } else {
                Weight::NORMAL
            });
        // The shaper requires at least one usable base face, even when none
        // of the requested families are installed on a headless computer.
        if fonts.get_font_matches(&attrs).is_empty() {
            return Err(WalkthroughError::document_export(
                "No system font is available to render the walkthrough. Install a sans-serif font and try again.",
            ));
        }
        let mut buffer = Buffer::new_empty(Metrics::new(size as f32, size as f32 * 1.4));
        buffer.set_size(&mut fonts, Some(width as f32), None);
        buffer.set_text(&mut fonts, text, &attrs, Shaping::Advanced);
        buffer
            .layout_runs()
            .map(|run| self.row(&mut fonts, run, size))
            .collect()
    }

    fn row(&mut self, fonts: &mut FontSystem, run: LayoutRun<'_>, size: f64) -> Result<Row> {
        // A ligature may represent several letters. Multiple marks can also
        // share a source offset. Keep each cluster together and position it at
        // the shaper's visual coordinate, even for right-to-left scripts.
        let mut clusters: BTreeMap<usize, Vec<&LayoutGlyph>> = BTreeMap::new();
        for glyph in run.glyphs {
            clusters.entry(glyph.start).or_default().push(glyph);
        }
        let mut positions = Vec::with_capacity(clusters.len());
        let mut text = String::new();
        for (start, group) in clusters {
            let end = group.iter().map(|g| g.end).max().unwrap_or(start);
            let source = &run.text[start..end];
            let left = group.iter().map(|g| g.x).fold(f32::INFINITY, f32::min);
            let factor = EM / size as f32;
            let width = (group.iter().map(|g| g.w).sum::<f32>() * factor).round() as i32;
            let shapes = group
                .iter()
                .map(|g| {
                    let (key, _, _) =
                        CacheKey::new(g.font_id, g.glyph_id, EM, (0., 0.), g.cache_key_flags);
                    let dx = ((g.x - left) * factor + g.x_offset * EM).round() as i32;
                    let dy = (g.y_offset * EM - g.y * factor).round() as i32;
                    (key, dx, dy)
                })
                .collect();
            let cluster = Cluster {
                text: source.into(),
                width,
                shapes,
            };
            let id = if let Some(&id) = self.indices.get(&cluster) {
                id
            } else {
                let id = self.glyphs.len();
                let cache = self.cache.get_or_insert_with(SwashCache::new);
                let program = glyph_program(&cluster, cache, fonts)?;
                self.glyphs.push(Glyph {
                    text: source.into(),
                    width,
                    program,
                });
                self.indices.insert(cluster, id);
                id
            };
            text.push_str(source);
            positions.push((id, f64::from(left), f64::from(width) * size / f64::from(EM)));
        }
        Ok(Row { text, positions })
    }

    /// Character programs first, then a font dictionary and CMap per group.
    pub fn objects(self, first: usize) -> (String, Vec<Vec<u8>>) {
        let mut resources = String::new();
        let mut objects = Vec::new();
        for (face, group) in self.glyphs.chunks(PER_FACE).enumerate() {
            let id = first + self.glyphs.len() + face * 2;
            let _ = write!(resources, " /U{face} {id} 0 R");
            let mut names = String::new();
            let mut widths = String::new();
            let mut programs = String::new();
            let mut map = format!(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Walkthrough{face} def\n/CMapType 2 def\n1 begincodespacerange\n<01> <FF>\nendcodespacerange\n{} beginbfchar\n",
                group.len()
            );
            for (index, glyph) in group.iter().enumerate() {
                let code = index + 1;
                let _ = write!(names, "/c{code} ");
                let _ = write!(widths, "{} ", glyph.width);
                let _ = write!(
                    programs,
                    "/c{code} {} 0 R ",
                    first + face * PER_FACE + index
                );
                let _ = write!(map, "<{code:02X}> <");
                for unit in glyph.text.encode_utf16() {
                    let _ = write!(map, "{unit:04X}");
                }
                map.push_str(">\n");
            }
            map.push_str(
                "endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend end",
            );
            let font = format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [-1000 -1000 3000 2000] \
                /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << {programs}>> /Resources << >> \
                /Encoding << /Type /Encoding /Differences [1 {names}] >> \
                /FirstChar 1 /LastChar {} /Widths [{widths}] /ToUnicode {} 0 R >>",
                group.len(),
                id + 1,
            );
            objects.push(font.into_bytes());
            objects.push(
                format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()).into_bytes(),
            );
        }
        let mut result: Vec<_> = self.glyphs.into_iter().map(|g| g.program).collect();
        result.extend(objects);
        (resources, result)
    }
}

fn glyph_program(
    cluster: &Cluster,
    cache: &mut SwashCache,
    fonts: &mut FontSystem,
) -> Result<Vec<u8>> {
    let mut program = format!("{} 0 d0\n", cluster.width);
    for &(key, x, y) in &cluster.shapes {
        let Some(outline) = cache
            .get_outline_commands_uncached(fonts, key)
            .filter(|path| !path.is_empty())
        else {
            if !cluster.text.chars().all(char::is_whitespace) {
                paint_bitmap(&mut program, cache, fonts, key, x, y);
            }
            continue;
        };
        let _ = writeln!(program, "q 1 0 0 1 {x} {y} cm");
        let mut last = (0., 0.);
        for command in &outline {
            match command {
                Command::MoveTo(p) => {
                    let _ = writeln!(program, "{:.0} {:.0} m", p.x, p.y);
                    last = (p.x, p.y);
                }
                Command::LineTo(p) => {
                    let _ = writeln!(program, "{:.0} {:.0} l", p.x, p.y);
                    last = (p.x, p.y);
                }
                Command::CurveTo(a, b, p) => {
                    let _ = writeln!(
                        program,
                        "{:.0} {:.0} {:.0} {:.0} {:.0} {:.0} c",
                        a.x, a.y, b.x, b.y, p.x, p.y
                    );
                    last = (p.x, p.y);
                }
                Command::QuadTo(a, p) => {
                    // PDF has only cubic Béziers. Convert the quadratic
                    // control point without flattening it to line segments.
                    let _ = writeln!(
                        program,
                        "{:.0} {:.0} {:.0} {:.0} {:.0} {:.0} c",
                        (last.0 + 2. * a.x) / 3.,
                        (last.1 + 2. * a.y) / 3.,
                        (p.x + 2. * a.x) / 3.,
                        (p.y + 2. * a.y) / 3.,
                        p.x,
                        p.y
                    );
                    last = (p.x, p.y);
                }
                Command::Close => program.push_str("h\n"),
            }
        }
        program.push_str("f Q\n");
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(program.as_bytes())?;
    let compressed = encoder.finish()?;
    let mut stream = format!(
        "<< /Filter /FlateDecode /Length {} >>\nstream\n",
        compressed.len()
    )
    .into_bytes();
    stream.extend(compressed);
    stream.extend_from_slice(b"\nendstream");
    Ok(stream)
}

// A few families, especially color emoji on Linux and macOS, supply only
// bitmap strikes. Keep a single inline image in the shared character program.
fn paint_bitmap(
    program: &mut String,
    cache: &mut SwashCache,
    fonts: &mut FontSystem,
    mut key: CacheKey,
    x: i32,
    y: i32,
) {
    const PIXELS: f32 = 64.;
    key.font_size_bits = PIXELS.to_bits();
    let Some(image) = cache.get_image_uncached(fonts, key) else {
        return;
    };
    let placement = image.placement;
    let (w, h) = (placement.width, placement.height);
    if w == 0 || h == 0 || !matches!(image.content, SwashContent::Color) {
        return;
    }
    let scale = EM / PIXELS;
    let _ = writeln!(
        program,
        "q {:.2} 0 0 {:.2} {:.2} {:.2} cm BI /W {w} /H {h} /BPC 8 /CS /RGB /F /AHx ID",
        w as f32 * scale,
        h as f32 * scale,
        x as f32 + placement.left as f32 * scale,
        y as f32 + (placement.top as f32 - h as f32) * scale
    );
    for &[r, g, b, alpha] in image.data.as_chunks::<4>().0 {
        for component in [r, g, b] {
            let value = 255 - (255 - u16::from(component)) * u16::from(alpha) / 255;
            let _ = write!(program, "{value:02X}");
        }
    }
    program.push_str(">\nEI Q\n");
}

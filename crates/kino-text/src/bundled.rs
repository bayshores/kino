//! The fonts that ship inside kino: Inter, Montserrat and Noto Serif.
//!
//! The files are part of the program, so the app, the command line and the server draw the
//! same text with no setup. They are decoded once per process and shared by every registry.

use std::sync::{Arc, OnceLock};

use crate::FontStyle;
use crate::registry::{FontRegistrationMetadata, RegisteredFace, build_registered_face};

macro_rules! bundled {
    ($($name:literal . $ext:literal, $family:literal, $weight:literal, $style:ident;)*) => {
        [$((
            $name,
            $family,
            $weight,
            FontStyle::$style,
            include_bytes!(concat!("../../../assets/fonts/", $name, ".", $ext)).as_slice(),
        )),*]
    };
}

type BundledFile = (&'static str, &'static str, f64, FontStyle, &'static [u8]);

const FILES: [BundledFile; 20] = bundled! {
    "Inter-400"."ttf", "Inter", 400.0, Normal;
    "Inter-400-italic"."woff2", "Inter", 400.0, Italic;
    "Inter-500"."ttf", "Inter", 500.0, Normal;
    "Inter-500-italic"."woff2", "Inter", 500.0, Italic;
    "Inter-600"."ttf", "Inter", 600.0, Normal;
    "Inter-600-italic"."woff2", "Inter", 600.0, Italic;
    "Inter-700"."ttf", "Inter", 700.0, Normal;
    "Inter-700-italic"."woff2", "Inter", 700.0, Italic;
    "Montserrat-400"."woff2", "Montserrat", 400.0, Normal;
    "Montserrat-400-italic"."woff2", "Montserrat", 400.0, Italic;
    "Montserrat-500"."woff2", "Montserrat", 500.0, Normal;
    "Montserrat-500-italic"."woff2", "Montserrat", 500.0, Italic;
    "Montserrat-600"."woff2", "Montserrat", 600.0, Normal;
    "Montserrat-600-italic"."woff2", "Montserrat", 600.0, Italic;
    "Montserrat-700"."woff2", "Montserrat", 700.0, Normal;
    "Montserrat-700-italic"."woff2", "Montserrat", 700.0, Italic;
    "NotoSerif-400"."woff2", "Noto Serif", 400.0, Normal;
    "NotoSerif-400-italic"."woff2", "Noto Serif", 400.0, Italic;
    "NotoSerif-700"."woff2", "Noto Serif", 700.0, Normal;
    "NotoSerif-700-italic"."woff2", "Noto Serif", 700.0, Italic;
};

/// Every bundled face, decoded on first use and kept for the life of the process.
pub(crate) fn bundled_faces() -> &'static [Arc<RegisteredFace>] {
    static FACES: OnceLock<Vec<Arc<RegisteredFace>>> = OnceLock::new();
    FACES.get_or_init(|| {
        FILES
            .iter()
            .map(|(name, family, weight, style, bytes)| {
                let metadata = FontRegistrationMetadata {
                    id: Some(format!("bundled:{name}")),
                    family: Some((*family).to_string()),
                    weight: Some(*weight),
                    style: Some(*style),
                    source: Some(format!("/api/fonts/{name}")),
                    ..Default::default()
                };
                let face = build_registered_face(bytes.to_vec(), metadata);
                Arc::new(face.unwrap_or_else(|e| panic!("bundled font {name}: {e}")))
            })
            .collect()
    })
}

/// The plain OpenType bytes of every bundled font, for a renderer with its own font list (SVG).
pub fn bundled_font_files() -> impl Iterator<Item = Arc<Vec<u8>>> {
    bundled_faces().iter().map(|face| Arc::clone(&face.bytes))
}

#[cfg(test)]
mod tests {
    use crate::{FontRegistry, FontSpec, FontStyle};

    /// WOFF2 files decode, and each family, weight and style answers with its own face.
    #[test]
    fn bundled_fonts_resolve_by_family_weight_and_style() {
        let fonts = FontRegistry::with_bundled();
        assert_eq!(fonts.entries().len(), super::FILES.len());
        for (family, weight, style, id) in [
            ("Inter", 500.0, FontStyle::Normal, "bundled:Inter-500"),
            (
                "Montserrat",
                700.0,
                FontStyle::Normal,
                "bundled:Montserrat-700",
            ),
            (
                "Noto Serif",
                400.0,
                FontStyle::Italic,
                "bundled:NotoSerif-400-italic",
            ),
        ] {
            let spec = FontSpec {
                family: family.to_string(),
                weight,
                style,
                ..Default::default()
            };
            let face = fonts.resolve(&spec).expect("bundled face");
            assert_eq!(face.face.entry.id, id);
            assert!(!face.missing_reference);
        }
    }
}

//! What a document says about the fonts it names.

use std::sync::Arc;

use super::macros::{ir_struct, no_rules};

ir_struct! {
    /// What a document says about a font it names (an entry of its font table, `w:font`),
    /// for choosing another font where this one is missing: Word then takes the font of
    /// the alternative name, else one of the design.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FontDescription {
        /// The font family, as [`RunFonts`](super::RunFonts) names it.
        str name: Arc<str> => with_name;
        /// Another name of the font (`w:altName`), which may be one of another font.
        opt_str alternative_name: Option<Arc<str>> => with_alternative_name;
        /// The kind of design.
        copy design: FontDesign => with_design;
        /// Whether it is a font for East Asian text: its character set (`w:charset`) is
        /// Japanese, Korean or Chinese.
        copy east_asian: bool => with_east_asian;
    }
}

impl FontDescription {
    /// A font of which the document gives only the name.
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            alternative_name: None,
            design: FontDesign::Unknown,
            east_asian: false,
        }
    }
}

/// The kind of design of a font, as far as the choice of a font in its place depends on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FontDesign {
    /// The document does not say, or says one that no common font stands for, such as a
    /// font like handwriting.
    #[default]
    Unknown,
    /// Proportional with serifs, like Times New Roman.
    Serif,
    /// Proportional without serifs, like Arial.
    SansSerif,
    /// Fixed pitch, like Courier New.
    Monospace,
    /// A symbol font, like Wingdings: its characters are codes of pictures.
    Symbol,
}

no_rules!(FontDesign);

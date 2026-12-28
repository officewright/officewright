//! The formatting of runs in effect: the document defaults, the paragraph style, the
//! character style and direct formatting, with theme fonts and theme colours resolved.

use std::sync::Arc;

use officewright_core::Pt;

use super::table::TableText;
use super::{Formats, GivingWay, Layer, overwrite, style_index};
use crate::model::Document;
use crate::model::format::{CharacterFormat, FontFamilies};
use crate::model::properties::{
    Color, ColorValue, FontChoices, FontHint, Highlight, Ligatures, RunProperties, Shading,
    TextEffects, ThemeColor, ThemeFont, Toggle, UnderlineStyle, VerticalPosition,
};
use crate::model::settings::{ColorSchemeIndex, ColorSchemeMapping};
use crate::model::styles::StyleKind;

/// Word's font when nothing in the hierarchy gives one (MS-OI29500 §17.3.2.26(c)).
pub(super) const DEFAULT_FONT: &str = "Times New Roman";

/// The font size when nothing in the hierarchy gives one, though the document defaults
/// give run properties. The standard leaves it to the application (§17.3.2.38); not
/// confirmed against Word yet. Without run properties in the document defaults Word
/// gives its own, 11 pt among them (see [`word_run_defaults`]).
const DEFAULT_SIZE: Pt = Pt(10.0);

/// The Latin typefaces of the theme Word uses when a document has no theme part, its
/// default Office theme: major and minor (the theme Word writes into the re-saved copy of
/// the corpus file `word-rules/E-defaults-empty.docx`, Word 16.0.17932). Its East Asian
/// and complex script typefaces are empty, so those slots fall back as with a theme,
/// unless a theme font language names a script of [`OFFICE_THEME_SCRIPTS`].
const OFFICE_THEME_LATIN: [&str; 2] = ["Calibri Light", "Calibri"];

/// The typefaces the same theme gives scripts, by their ISO 15924 codes, major and minor,
/// in the order Word writes them (`a:font` of `a:majorFont` and `a:minorFont` in
/// `word/theme/theme1.xml` of `tests/corpus/resaved/word-rules/E-defaults-empty.docx`,
/// the copy Word 16.0.17932 re-saved). The maintainer allowed keeping them as data with
/// that source named (#155).
const OFFICE_THEME_SCRIPTS: [(&str, &str, &str); 47] = [
    ("Jpan", "游ゴシック Light", "游明朝"),
    ("Hang", "맑은 고딕", "맑은 고딕"),
    ("Hans", "等线 Light", "等线"),
    ("Hant", "新細明體", "新細明體"),
    ("Arab", "Times New Roman", "Arial"),
    ("Hebr", "Times New Roman", "Arial"),
    ("Thai", "Angsana New", "Cordia New"),
    ("Ethi", "Nyala", "Nyala"),
    ("Beng", "Vrinda", "Vrinda"),
    ("Gujr", "Shruti", "Shruti"),
    ("Khmr", "MoolBoran", "DaunPenh"),
    ("Knda", "Tunga", "Tunga"),
    ("Guru", "Raavi", "Raavi"),
    ("Cans", "Euphemia", "Euphemia"),
    ("Cher", "Plantagenet Cherokee", "Plantagenet Cherokee"),
    ("Yiii", "Microsoft Yi Baiti", "Microsoft Yi Baiti"),
    ("Tibt", "Microsoft Himalaya", "Microsoft Himalaya"),
    ("Thaa", "MV Boli", "MV Boli"),
    ("Deva", "Mangal", "Mangal"),
    ("Telu", "Gautami", "Gautami"),
    ("Taml", "Latha", "Latha"),
    ("Syrc", "Estrangelo Edessa", "Estrangelo Edessa"),
    ("Orya", "Kalinga", "Kalinga"),
    ("Mlym", "Kartika", "Kartika"),
    ("Laoo", "DokChampa", "DokChampa"),
    ("Sinh", "Iskoola Pota", "Iskoola Pota"),
    ("Mong", "Mongolian Baiti", "Mongolian Baiti"),
    ("Viet", "Times New Roman", "Arial"),
    ("Uigh", "Microsoft Uighur", "Microsoft Uighur"),
    ("Geor", "Sylfaen", "Sylfaen"),
    ("Armn", "Arial", "Arial"),
    ("Bugi", "Leelawadee UI", "Leelawadee UI"),
    ("Bopo", "Microsoft JhengHei", "Microsoft JhengHei"),
    ("Java", "Javanese Text", "Javanese Text"),
    ("Lisu", "Segoe UI", "Segoe UI"),
    ("Mymr", "Myanmar Text", "Myanmar Text"),
    ("Nkoo", "Ebrima", "Ebrima"),
    ("Olck", "Nirmala UI", "Nirmala UI"),
    ("Osma", "Ebrima", "Ebrima"),
    ("Phag", "Phagspa", "Phagspa"),
    ("Syrn", "Estrangelo Edessa", "Estrangelo Edessa"),
    ("Syrj", "Estrangelo Edessa", "Estrangelo Edessa"),
    ("Syre", "Estrangelo Edessa", "Estrangelo Edessa"),
    ("Sora", "Nirmala UI", "Nirmala UI"),
    ("Tale", "Microsoft Tai Le", "Microsoft Tai Le"),
    ("Talu", "Microsoft New Tai Lue", "Microsoft New Tai Lue"),
    ("Tfng", "Ebrima", "Ebrima"),
];

/// The toggle properties of ECMA-376 §17.7.3.
const TOGGLES: [Toggle; 12] = [
    Toggle::Bold,
    Toggle::BoldComplexScript,
    Toggle::Italic,
    Toggle::ItalicComplexScript,
    Toggle::Caps,
    Toggle::SmallCaps,
    Toggle::Strike,
    Toggle::Outline,
    Toggle::Shadow,
    Toggle::Emboss,
    Toggle::Imprint,
    Toggle::Vanish,
];

impl Formats<'_> {
    /// Combines the levels of the hierarchy for a run, or a list label as `resolving`
    /// says, whose paragraph style has the index `paragraph_style` and whose own
    /// properties are `direct`; a label has what its level gives laid over them. In a
    /// cell, `table`, what the table style gives, lies between the document defaults and
    /// the paragraph style (ECMA-376 Part 1, §17.7.2). A run without a `w:rStyle` gets no character style: Word's default
    /// character style is DefaultParagraphFont, whose children it ignores.
    pub(super) fn resolve_run(
        &mut self,
        paragraph_style: Option<usize>,
        direct: &RunProperties,
        table: Option<&TableText>,
        resolving: Resolving<'_>,
    ) -> CharacterFormat {
        let label = match resolving {
            Resolving::Run => None,
            Resolving::Label(level) => level,
        };
        let document = self.document;
        let defaults = self.run_defaults();
        let table = table.map(|table| &table.character);
        // A size that the paragraph style takes from the default paragraph style may give
        // way to the table style's (`Formats::sizes_giving_way`,
        // `Formats::takes_from_default_style`).
        let giving_way = if table.is_some() && paragraph_style.is_some() {
            self.sizes_giving_way()
        } else {
            &[]
        };
        let paragraph = paragraph_style.map(|index| {
            self.characters
                .level(document, index, &CharacterLevel::default())
        });
        let character_style = direct
            .style
            .as_deref()
            .and_then(|id| style_index(document, id, StyleKind::Character));
        let character = character_style.map(|index| {
            self.characters
                .level(document, index, &CharacterLevel::default())
        });
        let direct = CharacterLevel::of(direct);

        // Each level replaces what it gives.
        let mut effect = CharacterLevel::clone(&defaults);
        if let Some(table) = table {
            effect.overlay(table);
        }
        if let Some(paragraph) = &paragraph {
            effect.overlay(paragraph);
            if let (Some(table), Some(style)) =
                (table.filter(|_| !giving_way.is_empty()), paragraph_style)
            {
                let small = |size: Option<Pt>| size.is_some_and(|size| giving_way.contains(&size));
                if small(paragraph.size)
                    && table.size.is_some()
                    && self.takes_from_default_style(style, GivingWay::Size)
                {
                    effect.size = table.size;
                }
                if small(paragraph.size_complex_script)
                    && table.size_complex_script.is_some()
                    && self.takes_from_default_style(style, GivingWay::SizeComplexScript)
                {
                    effect.size_complex_script = table.size_complex_script;
                }
            }
        }
        if let Some(character) = &character {
            effect.overlay(character);
        }
        // Of the highlights below the level, Word draws only one written on the mark itself
        // behind a list label: word-rules/E-list-label-mark-highlight.docx (#816), which
        // shows it for the mark's character style. That those of the paragraph style, a table
        // style and the document defaults are left out too is a hypothesis.
        if matches!(resolving, Resolving::Label(_)) {
            effect.highlight = None;
        }
        effect.overlay(&direct);
        // Word underlines a list label only as its level says, whatever the mark, its
        // character style and the paragraph style give: word-rules/E-list-label-format.docx,
        // case 05 (#330), and E-list-label-mark-style.docx, cases 07 to 09 (#816). For those
        // of a table style and the document defaults it is a hypothesis.
        if matches!(resolving, Resolving::Label(_)) {
            (effect.underline_style, effect.underline_color) = (None, None);
        }
        if let Some(label) = label {
            effect.overlay(label);
        }

        // On/off properties: toggle properties by ECMA-376 §17.7.3, the others by the
        // last level that gives them.
        let value = |level: Option<&CharacterLevel>, toggle: usize| {
            level.and_then(|level| level.toggles.get(toggle).copied().flatten())
        };
        let mut toggles = [false; Toggle::COUNT];
        for (index, slot) in toggles.iter_mut().enumerate() {
            let is = |toggle: Toggle| toggle as usize == index;
            let defaults = value(Some(&defaults), index);
            let table = value(table, index);
            let paragraph = value(paragraph.as_deref(), index);
            let character = value(character.as_deref(), index);
            let direct = value(Some(&direct), index);
            *slot = if TOGGLES.into_iter().any(is) {
                toggle(defaults, [table, paragraph, character], direct)
            } else {
                // Word ignores webHidden in a character style (MS-OI29500 §17.3.2.44(a)).
                let character = character.filter(|_| !is(Toggle::WebHidden));
                direct
                    .or(character)
                    .or(paragraph)
                    .or(table)
                    .or(defaults)
                    .unwrap_or(false)
            };
            // The list level's value, like direct formatting, sets it, as [MS-DOC] applies
            // the level's properties to the number text ("Determining List Formatting of
            // a Paragraph", part 3, step 2) and Word's render of
            // word-rules/E-list-label-format.docx shows (cases 01 to 03).
            if let Some(value) = value(label, index) {
                *slot = value;
            }
        }
        // Word ignores specVanish unless the text is hidden too (MS-OI29500 §17.3.2.36(a)).
        if toggles.get(Toggle::Vanish as usize) != Some(&true) {
            if let Some(spec_vanish) = toggles.get_mut(Toggle::SpecVanish as usize) {
                *spec_vanish = false;
            }
        }

        CharacterFormat {
            style: character_style
                .and_then(|index| document.styles.styles.get(index))
                .map(|style| Arc::clone(&style.id)),
            fonts: self.families(&effect),
            size: effect.size.unwrap_or(DEFAULT_SIZE),
            size_complex_script: effect.size_complex_script.unwrap_or(DEFAULT_SIZE),
            toggles,
            color: effect
                .color
                .as_ref()
                .map_or(ColorValue::Auto, |color| resolve_color(document, color)),
            underline: effect
                .underline_style
                .filter(|style| *style != UnderlineStyle::None),
            underline_color: effect
                .underline_color
                .as_ref()
                .map_or(ColorValue::Auto, |color| resolve_color(document, color)),
            vertical_position: effect
                .vertical_position
                .unwrap_or(VerticalPosition::Baseline),
            position: effect.position.unwrap_or(Pt(0.0)),
            spacing: effect.spacing.unwrap_or(Pt(0.0)),
            scale: effect.scale.unwrap_or(100),
            // A kerning size of 0 is no kerning, as Word writes it.
            kerning: effect.kerning.filter(|size| size.0 > 0.0),
            highlight: effect
                .highlight
                .filter(|highlight| *highlight != Highlight::None),
            shading: effect.shading,
            language_latin: effect.languages[0].clone(),
            language_east_asia: effect.languages[1].clone(),
            language_bidi: effect.languages[2].clone(),
            ligatures: effect.ligatures.unwrap_or_default(),
            contextual_alternates: effect.contextual_alternates.unwrap_or(false),
            emphasis_mark: effect.emphasis_mark.unwrap_or(false),
            border: effect.border.unwrap_or(false),
            text_effects: effect.text_effects,
            font_choices: effect.font_choices,
        }
    }

    /// Whether the paragraph style at `style` gives runs another size, or with
    /// `complex_script` another complex script size, than `parent`, the style it is based
    /// on, each with the styles it is based on.
    pub(super) fn changes_size(
        &mut self,
        style: usize,
        parent: usize,
        complex_script: bool,
    ) -> bool {
        let document = self.document;
        let [style, parent] = [style, parent].map(|index| {
            self.characters
                .level(document, index, &CharacterLevel::default())
        });
        if complex_script {
            style.size_complex_script != parent.size_complex_script
        } else {
            style.size != parent.size
        }
    }

    /// What the document defaults give to runs; Word's own when they give no run
    /// properties.
    fn run_defaults(&mut self) -> Arc<CharacterLevel> {
        let document = self.document;
        Arc::clone(
            self.character_defaults
                .get_or_insert_with(|| Arc::new(run_defaults(document))),
        )
    }

    /// The font families of a level, theme fonts resolved through the document's theme,
    /// each theme font once for all runs. The names are shared with the level, not
    /// copied, however long they are.
    fn families(&mut self, level: &CharacterLevel) -> FontFamilies {
        let mut slots: [Option<Arc<str>>; 4] = Default::default();
        for (slot, font) in slots.iter_mut().zip(&level.fonts) {
            *slot = match font {
                Some(FontSlot::Name(name)) => Some(Arc::clone(name)),
                Some(FontSlot::Theme(theme, written)) => {
                    self.theme_font(*theme).or_else(|| written.clone())
                }
                None => None,
            };
        }
        let [ascii, high_ansi, east_asia, complex_script] =
            slots.map(|slot| slot.unwrap_or_else(|| Arc::clone(&self.default_font)));
        FontFamilies {
            ascii,
            high_ansi,
            east_asia,
            complex_script,
            hint: level.hint,
        }
    }

    /// The typeface a theme font stands for, looked up once per theme font.
    fn theme_font(&mut self, font: ThemeFont) -> Option<Arc<str>> {
        let document = self.document;
        self.theme_fonts
            .entry(font)
            .or_insert_with(|| theme_font(document, font).map(Into::into))
            .clone()
    }
}

/// What the document defaults give to runs: their run properties, or Word's own when
/// they give none.
fn run_defaults(document: &Document) -> CharacterLevel {
    let styles = crate::model::Styles::new(document);
    if styles.has_default_run_properties() {
        CharacterLevel::of(&styles.default_run_properties())
    } else {
        word_run_defaults()
    }
}

/// The run properties Word gives when the document defaults give none (no `w:rPr` in
/// `w:docDefaults/w:rPrDefault`): those it writes into `w:rPrDefault` when it saves such
/// a document again (the re-saved copy of the corpus file
/// `word-rules/E-defaults-empty.docx`, Word 16.0.17932), whose render shows Calibri
/// 11 pt. They are the theme's minor fonts, 11 pt, kerning from 1 pt and standard and
/// contextual ligatures (`w14:ligatures`). Word also writes languages there, which may
/// be those of its user's editing settings and are left out.
fn word_run_defaults() -> CharacterLevel {
    let theme = |font| Some(FontSlot::Theme(font, None));
    CharacterLevel {
        fonts: [
            theme(ThemeFont::MinorHAnsi),
            theme(ThemeFont::MinorHAnsi),
            theme(ThemeFont::MinorEastAsia),
            theme(ThemeFont::MinorBidi),
        ],
        size: Some(Pt(11.0)),
        size_complex_script: Some(Pt(11.0)),
        kerning: Some(Pt(1.0)),
        ligatures: Some(Ligatures {
            standard: true,
            contextual: true,
            ..Ligatures::default()
        }),
        ..CharacterLevel::default()
    }
}

/// The value of a toggle property in effect, from the value each level of the hierarchy
/// gives: the document defaults; the `styles`, in a cell the table style, then the
/// paragraph style and the character style, each the first value up its `w:basedOn`
/// chain; and direct formatting.
///
/// Direct formatting sets the value (ECMA-376 §17.7.3). Each style flips the value when
/// its own differs from the document defaults': with defaults of false that is the
/// standard's XOR of the levels that give true; with defaults of true it is Word's rule
/// that the value is true when an even number of levels give false, a level without a
/// value taking the defaults' (MS-OI29500 §17.7.3(a), (b)). With the defaults alone below
/// it, a paragraph style so sets the value rather than combining with what is below, as
/// Word does (MS-OI29500 §17.7.8(a)). Word's renders of `word-rules/E-style-toggles.docx`
/// and `E-style-toggles-defaults.docx` show this, and those of `E-table-style-toggles.docx`
/// and `E-table-style-toggles-defaults.docx` show a table style flipping the value as one
/// more such level: a bold table style and a bold paragraph or character style give text
/// that is not bold.
fn toggle(defaults: Option<bool>, styles: [Option<bool>; 3], direct: Option<bool>) -> bool {
    let default = defaults.unwrap_or(false);
    let mut value = default;
    for style in styles {
        if style.is_some_and(|style| style != default) {
            value = !value;
        }
    }
    direct.unwrap_or(value)
}

/// A font as a level writes it: by name, or as a font of the theme, with the name
/// written next to it, which Word writes as the theme font's typeface and which stands in
/// when the theme gives the font no typeface. A document without a theme has Word's
/// default theme.
#[derive(Clone, Debug)]
enum FontSlot {
    Name(Arc<str>),
    Theme(ThemeFont, Option<Arc<str>>),
}

/// What one level of the hierarchy gives — the document defaults, a style with the
/// styles it is based on, or direct formatting — or what several levels give together.
#[derive(Clone, Debug, Default)]
pub(super) struct CharacterLevel {
    /// ascii, hAnsi, eastAsia, cs.
    fonts: [Option<FontSlot>; 4],
    hint: Option<FontHint>,
    toggles: [Option<bool>; Toggle::COUNT],
    color: Option<Color>,
    underline_style: Option<UnderlineStyle>,
    underline_color: Option<Color>,
    size: Option<Pt>,
    size_complex_script: Option<Pt>,
    vertical_position: Option<VerticalPosition>,
    position: Option<Pt>,
    spacing: Option<Pt>,
    scale: Option<u16>,
    kerning: Option<Pt>,
    highlight: Option<Highlight>,
    shading: Option<Shading>,
    languages: [Option<Arc<str>>; 3],
    ligatures: Option<Ligatures>,
    contextual_alternates: Option<bool>,
    emphasis_mark: Option<bool>,
    border: Option<bool>,
    text_effects: TextEffects,
    font_choices: FontChoices,
}

impl FontChoices {
    /// Lays `above` over these choices, each on its own.
    fn overlay(&mut self, above: &Self) {
        overwrite(&mut self.number_form, above.number_form);
        overwrite(&mut self.number_spacing, above.number_spacing);
        overwrite(&mut self.stylistic_sets, above.stylistic_sets);
    }
}

impl TextEffects {
    /// Lays `above` over these effects, each on its own.
    fn overlay(&mut self, above: &Self) {
        overwrite(&mut self.glow, above.glow);
        overwrite(&mut self.shadow, above.shadow);
        overwrite(&mut self.reflection, above.reflection);
        overwrite(&mut self.outline, above.outline);
        overwrite(&mut self.fill, above.fill);
        overwrite(&mut self.turned, above.turned);
        overwrite(&mut self.depth, above.depth);
    }
}

/// What [`Formats::resolve_run`] resolves.
#[derive(Clone, Copy, Debug)]
pub(super) enum Resolving<'l> {
    /// A run or a paragraph mark.
    Run,
    /// A list label, with what its level gives, if anything.
    Label(Option<&'l CharacterLevel>),
}

impl CharacterLevel {
    /// What a list level's `w:rPr` gives to its label. Word does not allow `w:rStyle`,
    /// `w:highlight`, `w:oMath` and `w:rPrChange` there (MS-OI29500 §17.9.24(a)), but it
    /// keeps a level's highlight when it saves and draws it behind the label
    /// (word-rules/E-list-label-rstyle.docx, case 02, #308), so the highlight is taken.
    /// Dropping `w:oMath` is our choice (`w:rStyle` and `w:rPrChange` are never read
    /// here). None when it gives nothing.
    pub(super) fn of_label(properties: &RunProperties) -> Option<Arc<Self>> {
        let mut level = Self::of(properties);
        if let Some(math) = level.toggles.get_mut(Toggle::Math as usize) {
            *math = None;
        }
        level.gives().then(|| Arc::new(level))
    }

    /// Whether the level gives anything.
    fn gives(&self) -> bool {
        let Self {
            fonts,
            hint,
            toggles,
            color,
            underline_style,
            underline_color,
            size,
            size_complex_script,
            vertical_position,
            position,
            spacing,
            scale,
            kerning,
            highlight,
            shading,
            languages,
            ligatures,
            contextual_alternates,
            emphasis_mark,
            border,
            text_effects,
            font_choices,
        } = self;
        fonts.iter().any(Option::is_some)
            || hint.is_some()
            || toggles.iter().any(Option::is_some)
            || color.is_some()
            || underline_style.is_some()
            || underline_color.is_some()
            || size.is_some()
            || size_complex_script.is_some()
            || vertical_position.is_some()
            || position.is_some()
            || spacing.is_some()
            || scale.is_some()
            || kerning.is_some()
            || highlight.is_some()
            || shading.is_some()
            || languages.iter().any(Option::is_some)
            || ligatures.is_some()
            || contextual_alternates.is_some()
            || emphasis_mark.is_some()
            || border.is_some()
            || text_effects.is_set()
            || font_choices.is_set()
    }

    /// What one `w:rPr` gives.
    pub(super) fn of(properties: &RunProperties) -> Self {
        let fonts = &properties.fonts;
        // In one w:rFonts the theme attribute wins over the font (§17.3.2.26).
        let slot = |name: &Option<String>, theme: Option<ThemeFont>| match theme {
            Some(theme) => Some(FontSlot::Theme(theme, name.as_deref().map(Into::into))),
            None => name.as_deref().map(|name| FontSlot::Name(name.into())),
        };
        let underline = properties.underline.as_ref();
        let language = &properties.language;
        // Word writes a size of 0 in some linked character styles (Word's own
        // DocumentMapChar and BalloonTextChar in documents of the corpus); it is not a
        // size, so the level gives none.
        let size = |size: Option<Pt>| size.filter(|size| size.0 > 0.0);
        Self {
            fonts: [
                slot(&fonts.ascii, fonts.ascii_theme),
                slot(&fonts.high_ansi, fonts.high_ansi_theme),
                slot(&fonts.east_asia, fonts.east_asia_theme),
                slot(&fonts.complex_script, fonts.complex_script_theme),
            ],
            hint: fonts.hint,
            toggles: properties.toggles,
            color: properties.color,
            // The style and the colour of an underline come from the hierarchy one by
            // one (MS-OI29500 §17.3.2.40(a), (c)).
            underline_style: underline.and_then(|underline| underline.style),
            underline_color: underline
                .map(|underline| underline.color)
                .filter(|color| color.value.is_some() || color.theme.is_some()),
            size: size(properties.size),
            size_complex_script: size(properties.size_complex_script),
            vertical_position: properties.vertical_position,
            position: properties.position,
            spacing: properties.spacing,
            scale: properties.scale,
            kerning: properties.kerning,
            highlight: properties.highlight,
            shading: properties.shading,
            languages: [&language.latin, &language.east_asia, &language.bidi]
                .map(|language| language.as_deref().map(Into::into)),
            ligatures: properties.ligatures,
            contextual_alternates: properties.contextual_alternates,
            emphasis_mark: properties.emphasis_mark,
            border: properties.border,
            text_effects: properties.text_effects,
            font_choices: properties.font_choices,
        }
    }
}

impl Layer for CharacterLevel {
    fn of_style(document: &Document, index: usize) -> Self {
        let mut level = document
            .styles
            .styles
            .get(index)
            .map(|style| {
                Self::of(&crate::model::Style::from_data(document, style).run_properties())
            })
            .unwrap_or_default();
        if (level.size.is_some() || level.size_complex_script.is_some())
            && super::drops_values_equal_to_defaults(document, index)
        {
            // Word's own defaults when the document's give no run properties: Word saves
            // word-rules/E-table-style-no-defaults.docx with its 11 pt written into them
            // and Normal's w:sz 22 left out, and draws its cells in the table style's
            // 14 pt (#698).
            let defaults = run_defaults(document);
            if level.size == defaults.size {
                level.size = None;
            }
            if level.size_complex_script == defaults.size_complex_script {
                level.size_complex_script = None;
            }
        }
        level
    }

    /// Lays `above` over this level: what it gives replaces what this one gives. A font
    /// or a theme font written later replaces either (MS-OI29500 §17.3.2.26(e)).
    fn overlay(&mut self, above: &Self) {
        for (slot, font) in self.fonts.iter_mut().zip(&above.fonts) {
            overwrite(slot, font.clone());
        }
        overwrite(&mut self.hint, above.hint);
        for (slot, value) in self.toggles.iter_mut().zip(above.toggles) {
            overwrite(slot, value);
        }
        overwrite(&mut self.color, above.color);
        overwrite(&mut self.underline_style, above.underline_style);
        overwrite(&mut self.underline_color, above.underline_color);
        overwrite(&mut self.size, above.size);
        overwrite(&mut self.size_complex_script, above.size_complex_script);
        overwrite(&mut self.vertical_position, above.vertical_position);
        overwrite(&mut self.position, above.position);
        overwrite(&mut self.spacing, above.spacing);
        overwrite(&mut self.scale, above.scale);
        overwrite(&mut self.kerning, above.kerning);
        overwrite(&mut self.highlight, above.highlight);
        overwrite(&mut self.shading, above.shading);
        for (slot, language) in self.languages.iter_mut().zip(&above.languages) {
            overwrite(slot, language.clone());
        }
        overwrite(&mut self.ligatures, above.ligatures);
        overwrite(&mut self.contextual_alternates, above.contextual_alternates);
        overwrite(&mut self.emphasis_mark, above.emphasis_mark);
        overwrite(&mut self.border, above.border);
        self.text_effects.overlay(&above.text_effects);
        self.font_choices.overlay(&above.font_choices);
    }
}

/// The typeface a theme font stands for (ECMA-376 §17.15.1.88): with `w:themeFontLang`,
/// the theme's font for the script of the language it gives for the slot (`w:val` for
/// ascii and hAnsi, `w:eastAsia`, `w:bidi`); else, or when the theme has no font for
/// that script, the theme's latin, ea or cs font; none for a complex script slot whose
/// language Word does not read or that has none. A document without a theme part has
/// Word's default theme ([`OFFICE_THEME_LATIN`], [`OFFICE_THEME_SCRIPTS`]).
fn theme_font(document: &Document, font: ThemeFont) -> Option<String> {
    let (major, slot) = match font {
        ThemeFont::MajorAscii | ThemeFont::MajorHAnsi => (true, Slot::Latin),
        ThemeFont::MajorEastAsia => (true, Slot::EastAsia),
        ThemeFont::MajorBidi => (true, Slot::ComplexScript),
        ThemeFont::MinorAscii | ThemeFont::MinorHAnsi => (false, Slot::Latin),
        ThemeFont::MinorEastAsia => (false, Slot::EastAsia),
        ThemeFont::MinorBidi => (false, Slot::ComplexScript),
    };
    let languages = document.settings.theme_font_languages();
    let language = match slot {
        Slot::Latin => languages.and_then(|l| l.latin()),
        Slot::EastAsia => languages.and_then(|l| l.east_asia()),
        Slot::ComplexScript => languages.and_then(|l| l.bidi()),
    };
    // A complex script theme font stands for no typeface when the theme font languages
    // give none Word reads for it: Word then draws its default, Times New Roman, not the
    // theme's cs font, as its renders of `word-rules/E-theme-font-lang-jv`, `-nqo`, `-sat`
    // and `-zgh` show (their re-saved copies write `<w:themeFontLang/>`). Without
    // `w:themeFontLang` at all, the theme's cs font is taken: a hypothesis until a Word
    // render shows such a document.
    if slot == Slot::ComplexScript && languages.is_some() && !language.is_some_and(word_reads) {
        return None;
    }
    let script = language.and_then(script_of);
    let not_empty = |typeface: &&str| !typeface.is_empty();
    let Some(theme) = document.theme.as_ref() else {
        let by_script = script.and_then(|script| {
            OFFICE_THEME_SCRIPTS
                .iter()
                .find(|(of, _, _)| *of == script)
                .map(|&(_, major_font, minor_font)| if major { major_font } else { minor_font })
        });
        let [major_latin, minor_latin] = OFFICE_THEME_LATIN;
        let by_slot = match slot {
            Slot::Latin => Some(if major { major_latin } else { minor_latin }),
            Slot::EastAsia | Slot::ComplexScript => None,
        };
        return by_script.or(by_slot).map(Into::into);
    };
    let scheme = theme.fonts()?;
    let collection = if major {
        scheme.major()
    } else {
        scheme.minor()
    };
    let by_slot = match slot {
        Slot::Latin => collection.latin(),
        Slot::EastAsia => collection.east_asian(),
        Slot::ComplexScript => collection.complex_script(),
    };
    let by_language = script
        .and_then(|script| collection.script(script))
        .filter(not_empty);
    by_language.or(by_slot.filter(not_empty)).map(Into::into)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Latin,
    EastAsia,
    ComplexScript,
}

/// The scripts themes give fonts for, by their ISO 15924 codes (Office's own `Uigh` and
/// `Viet` among them), as a script subtag of a language tag names them.
const THEME_SCRIPTS: [&str; 50] = [
    "Arab", "Armn", "Beng", "Cans", "Cher", "Cyrl", "Ethi", "Geor", "Grek", "Gujr", "Guru", "Hang",
    "Hans", "Hant", "Hebr", "Jpan", "Khmr", "Knda", "Laoo", "Latn", "Mlym", "Mong", "Orya", "Sinh",
    "Syrc", "Taml", "Telu", "Thaa", "Thai", "Tibt", "Uigh", "Viet", "Yiii", "Deva",
    // The others Word's default theme names (OFFICE_THEME_SCRIPTS).
    "Bugi", "Bopo", "Java", "Lisu", "Mymr", "Nkoo", "Olck", "Osma", "Phag", "Syrn", "Syrj", "Syre",
    "Sora", "Tale", "Talu", "Tfng",
];

/// The primary language subtags of the language tags Word reads: those of the tags with
/// an assigned LCID, the table of [MS-LCID] section 2.2 (revision 16.0 of 2024-04-23),
/// sorted. Word drops a theme font language that is not one of them as it opens the
/// document: its re-saved copies of `word-rules/E-theme-font-lang-jv`, `-nqo`, `-sat` and
/// `-zgh` write `<w:themeFontLang/>` for `jv-ID`, `nqo`, `sat` and `zgh-Tfng`, none of
/// which has an assigned LCID (section 2.2.1 lists `jv`, `nqo` and `zgh` with 0x1000, and
/// `sat` not at all), and keep `my-MM` (0x0455) of `-my`.
const WORD_LANGUAGES: [&str; 152] = [
    "af", "am", "ar", "arn", "as", "az", "ba", "be", "bg", "bin", "bn", "bo", "br", "bs", "ca",
    "chr", "co", "cs", "cy", "da", "de", "dsb", "dv", "dz", "el", "en", "es", "et", "eu", "fa",
    "ff", "fi", "fil", "fo", "fr", "fy", "ga", "gd", "gl", "gn", "gsw", "gu", "ha", "haw", "he",
    "hi", "hr", "hsb", "hu", "hy", "ibb", "id", "ig", "ii", "is", "it", "iu", "ja", "ka", "khb",
    "kk", "kl", "km", "kn", "ko", "kok", "kr", "ks", "ku", "ky", "la", "lb", "lo", "lt", "lv",
    "mi", "mk", "ml", "mn", "mni", "moh", "mr", "ms", "mt", "my", "nb", "ne", "nl", "nn", "no",
    "nso", "oc", "om", "or", "pa", "pap", "pl", "plt", "prs", "ps", "pt", "qps", "quc", "qut",
    "quz", "rm", "ro", "ru", "rw", "sa", "sah", "sd", "se", "si", "sk", "sl", "sma", "smj", "smn",
    "sms", "so", "sq", "sr", "st", "sv", "sw", "syr", "ta", "tdd", "te", "tg", "th", "ti", "tk",
    "tmz", "tn", "tr", "ts", "tt", "tzm", "ug", "uk", "ur", "uz", "ve", "vi", "wo", "xh", "yi",
    "yo", "zh", "zu",
];

/// Whether Word reads a language tag: one whose primary language subtag
/// [`WORD_LANGUAGES`] holds.
fn word_reads(language: &str) -> bool {
    let primary = language.split(['-', '_']).next().unwrap_or_default();
    WORD_LANGUAGES
        .binary_search(&primary.to_ascii_lowercase().as_str())
        .is_ok()
}

/// The ISO 15924 code of the script of a language tag, as themes name scripts for their
/// fonts (`Jpan`, `Arab`…): the tag's script subtag when it has one (`zh-Hant`,
/// `mn-Mong-CN`), else the usual script of the language. None for a tag Word does not
/// read ([`WORD_LANGUAGES`]), whatever its subtags: Word draws the Latin text of
/// `word-rules/E-theme-font-lang-zgh` (`zgh-Tfng`) in the theme's Latin font, not its
/// Tfng font.
fn script_of(language: &str) -> Option<&'static str> {
    if !word_reads(language) {
        return None;
    }
    let mut parts = language.split(['-', '_']);
    let primary = parts.next()?.to_ascii_lowercase();
    let mut region = String::new();
    for subtag in parts {
        if let Some(script) = THEME_SCRIPTS
            .iter()
            .find(|script| script.eq_ignore_ascii_case(subtag))
        {
            return Some(script);
        }
        if region.is_empty() && subtag.len() == 2 {
            region = subtag.to_ascii_uppercase();
        }
    }
    Some(match primary.as_str() {
        "ja" => "Jpan",
        "ko" => "Hang",
        "zh" if matches!(region.as_str(), "TW" | "HK" | "MO") => "Hant",
        "zh" => "Hans",
        "ar" | "fa" | "ur" | "ps" | "sd" => "Arab",
        "he" | "yi" => "Hebr",
        "th" => "Thai",
        "am" | "ti" => "Ethi",
        "bn" | "as" => "Beng",
        "gu" => "Gujr",
        "km" => "Khmr",
        "kn" => "Knda",
        "pa" => "Guru",
        "iu" => "Cans",
        "chr" => "Cher",
        "ii" => "Yiii",
        "bo" => "Tibt",
        "dv" => "Thaa",
        "hi" | "mr" | "ne" | "sa" | "kok" => "Deva",
        "te" => "Telu",
        "ta" => "Taml",
        "syr" => "Syrc",
        "or" => "Orya",
        "ml" => "Mlym",
        "lo" => "Laoo",
        "si" => "Sinh",
        // Word draws the Latin and complex script text of
        // `word-rules/E-theme-font-lang-my` (`my-MM`) in the theme's Mymr font.
        "my" => "Mymr",
        // Mongolian is written in the Mongolian script in China, in Cyrillic elsewhere.
        "mn" if region == "CN" => "Mong",
        "ru" | "uk" | "be" | "bg" | "mk" | "kk" | "ky" | "tg" | "mn" => "Cyrl",
        "el" => "Grek",
        "vi" => "Viet",
        "ug" => "Uigh",
        "ka" => "Geor",
        "hy" => "Armn",
        _ => return None,
    })
}

/// A colour in effect: a theme colour through the colour mapping and the theme, with its
/// tint or shade; else the value written, or automatic.
pub(super) fn resolve_color(document: &Document, color: &Color) -> ColorValue {
    let themed = color
        .theme
        .filter(|theme| *theme != ThemeColor::None)
        .and_then(|theme| theme_color(document, theme))
        .map(|(red, green, blue)| {
            // Word applies the tint when both are written (MS-OI29500 §17.3.2.6(b)).
            let (red, green, blue) = match (color.tint, color.shade) {
                (Some(tint), _) => adjust_luminance((red, green, blue), Adjust::Tint(tint)),
                (None, Some(shade)) => adjust_luminance((red, green, blue), Adjust::Shade(shade)),
                (None, None) => (red, green, blue),
            };
            ColorValue::Rgb(red, green, blue)
        });
    themed.or(color.value).unwrap_or(ColorValue::Auto)
}

/// The RGB value of a theme colour, through the document's colour mapping.
pub(crate) fn theme_color(document: &Document, theme: ThemeColor) -> Option<(u8, u8, u8)> {
    use ColorSchemeIndex as Index;
    let mapping = document.settings.color_scheme_mapping();
    let map = |pick: fn(&ColorSchemeMapping) -> Option<Index>| mapping.and_then(pick);
    // The colour the mapping gives, and the one a missing mapping stands for: text 1 and
    // 2 stand for dark 1 and 2 (MS-OI29500 §17.15.1.20(a), (b)).
    let (mapped, default) = match theme {
        ThemeColor::Dark1 => (None, Index::Dark1),
        ThemeColor::Light1 => (None, Index::Light1),
        ThemeColor::Dark2 => (None, Index::Dark2),
        ThemeColor::Light2 => (None, Index::Light2),
        ThemeColor::Text1 => (map(ColorSchemeMapping::text1), Index::Dark1),
        ThemeColor::Background1 => (map(ColorSchemeMapping::background1), Index::Light1),
        ThemeColor::Text2 => (map(ColorSchemeMapping::text2), Index::Dark2),
        ThemeColor::Background2 => (map(ColorSchemeMapping::background2), Index::Light2),
        ThemeColor::Accent1 => (map(|m| m.accent(1)), Index::Accent1),
        ThemeColor::Accent2 => (map(|m| m.accent(2)), Index::Accent2),
        ThemeColor::Accent3 => (map(|m| m.accent(3)), Index::Accent3),
        ThemeColor::Accent4 => (map(|m| m.accent(4)), Index::Accent4),
        ThemeColor::Accent5 => (map(|m| m.accent(5)), Index::Accent5),
        ThemeColor::Accent6 => (map(|m| m.accent(6)), Index::Accent6),
        ThemeColor::Hyperlink => (map(ColorSchemeMapping::hyperlink), Index::Hyperlink),
        ThemeColor::FollowedHyperlink => (
            map(ColorSchemeMapping::followed_hyperlink),
            Index::FollowedHyperlink,
        ),
        ThemeColor::None => return None,
    };
    let index = mapped.unwrap_or(default);
    document.theme.as_ref()?.colors()?.color(index)?.rgb()
}

#[derive(Clone, Copy)]
enum Adjust {
    Tint(u8),
    Shade(u8),
}

/// A tint or shade applied to the luminance of the colour in HSL, as Word does
/// (MS-OI29500 §17.3.2.6(a), (c)): a shade s multiplies it by s / 255, a tint t moves it
/// towards white, to L · t / 255 + 1 − t / 255. The channels are truncated: that gives
/// the implementer notes' examples, 4F81BD with tint 99 as 95B3D7 exactly and C0504D with
/// shade BF as 943734 for Word's 943634; how Word rounds is not documented.
fn adjust_luminance((red, green, blue): (u8, u8, u8), adjust: Adjust) -> (u8, u8, u8) {
    let (hue, saturation, luminance) = to_hsl(red, green, blue);
    let luminance = match adjust {
        Adjust::Shade(shade) => luminance * f64::from(shade) / 255.0,
        Adjust::Tint(tint) => {
            let tint = f64::from(tint) / 255.0;
            luminance * tint + (1.0 - tint)
        }
    };
    from_hsl(hue, saturation, luminance.clamp(0.0, 1.0))
}

fn to_hsl(red: u8, green: u8, blue: u8) -> (f64, f64, f64) {
    let [r, g, b] = [red, green, blue].map(|c| f64::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let luminance = (max + min) / 2.0;
    let delta = max - min;
    if delta == 0.0 {
        return (0.0, 0.0, luminance);
    }
    let saturation = if luminance > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } / 6.0;
    (hue, saturation, luminance)
}

fn from_hsl(hue: f64, saturation: f64, luminance: f64) -> (u8, u8, u8) {
    let chroma = (1.0 - (2.0 * luminance - 1.0).abs()) * saturation;
    let sector = hue * 6.0;
    let x = chroma * (1.0 - (sector.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match sector {
        s if s < 1.0 => (chroma, x, 0.0),
        s if s < 2.0 => (x, chroma, 0.0),
        s if s < 3.0 => (0.0, chroma, x),
        s if s < 4.0 => (0.0, x, chroma),
        s if s < 5.0 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = luminance - chroma / 2.0;
    let channel = |c: f64| {
        // The small addition keeps a channel that comes back as 191.999… from rounding
        // errors at 191, so that a colour without tint or shade keeps its value.
        // reason: the value is clamped to 0..=255 before the conversion.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let byte = ((c + m) * 255.0 + 1e-9).floor().clamp(0.0, 255.0) as u8;
        byte
    };
    (channel(r), channel(g), channel(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_s_languages_are_sorted_lower_case_primary_subtags() {
        // word_reads looks them up by binary search.
        assert!(WORD_LANGUAGES.windows(2).all(|pair| pair[0] < pair[1]));
        // From the review of #737: no first letters of the descriptive rows of section
        // 2.2's table ("Locale without assigned LCID", "Neither defined nor reserved",
        // "Reserved", "Unassigned LCID").
        for not_a_language in ["loc", "nei", "res", "una"] {
            assert!(!word_reads(not_a_language), "{not_a_language}");
        }
        assert!(WORD_LANGUAGES.iter().all(|language| {
            (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_lowercase())
        }));
        assert!(
            word_reads("MY-mm") && word_reads("en_US") && !word_reads("") && !word_reads("zgh")
        );
    }

    #[test]
    fn finds_the_script_of_a_language_tag() {
        let cases = [
            ("ja-JP", Some("Jpan")),
            ("zh-CN", Some("Hans")),
            ("zh-TW", Some("Hant")),
            ("zh-Hant", Some("Hant")),
            ("zh-Hans-HK", Some("Hans")),
            ("mn-MN", Some("Cyrl")),
            ("mn-Mong-CN", Some("Mong")),
            ("sr-Latn-RS", Some("Latn")),
            ("ar_SA", Some("Arab")),
            // E-theme-font-lang-my: Burmese takes Mymr.
            ("my-MM", Some("Mymr")),
            ("my", Some("Mymr")),
            // E-theme-font-lang-jv, -nqo, -sat, -zgh: languages without an assigned LCID
            // take no script, whatever their subtags.
            ("jv-ID", None),
            ("nqo", None),
            ("sat", None),
            ("zgh-Tfng", None),
            ("und-Mymr", None),
            // A language with an assigned LCID and a script subtag takes that script.
            ("tzm-Tfng-MA", Some("Tfng")),
            ("SR-cyrl", Some("Cyrl")),
            ("en-US", None),
            ("", None),
        ];
        for (language, script) in cases {
            assert_eq!(script_of(language), script, "{language}");
        }
    }

    #[test]
    fn a_full_tint_or_shade_keeps_the_colour() {
        for red in (0..=255).step_by(5) {
            for green in (0..=255).step_by(5) {
                for blue in (0..=255).step_by(5) {
                    let color = (red, green, blue);
                    assert_eq!(adjust_luminance(color, Adjust::Tint(255)), color);
                    assert_eq!(adjust_luminance(color, Adjust::Shade(255)), color);
                }
            }
        }
        assert_eq!(
            adjust_luminance((1, 2, 3), Adjust::Tint(0)),
            (255, 255, 255)
        );
        assert_eq!(adjust_luminance((250, 2, 3), Adjust::Shade(0)), (0, 0, 0));
    }
}

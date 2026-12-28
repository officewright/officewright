//! The formatting of paragraphs in effect: the document defaults, the paragraph style,
//! the list level and direct formatting (ECMA-376 Part 1, §17.7.2; Word applies the
//! paragraph style before the numbering, MS-OI29500 §17.7.2(a), but the indents of a style
//! that names the list itself after it: `ParagraphLevel::above_list`).

use std::collections::HashSet;
use std::sync::Arc;

use officewright_core::Pt;

use super::character::CharacterLevel;
use super::table::TableText;
use super::{
    Formats, GivingWay, IGNORED_STYLES, Layer, MAX_CELL_LEVELS, MAX_COMBINATIONS,
    drops_values_equal_to_defaults, overwrite, style_index,
};
use crate::model::Document;
use crate::model::format::{ListFormat, ParagraphFlag, ParagraphFormat};
use crate::model::numbering::ListLevel;
use crate::model::properties::{
    Border, Frame, Justification, LineSpacing, ParagraphBorders, ParagraphProperties, Shading,
    TabKind, TabStop,
};
use crate::model::styles::StyleKind;

/// How many tab stops a level, and a paragraph, keeps, those at the lowest positions:
/// at most this many set and this many cleared. Word's own format adds at most 64 stops
/// and removes at most 64 in one change ([MS-DOC] 2.9.179 PChgTabsAdd, 2.9.180
/// PChgTabsDel); without a bound, stops that every paragraph of a style inherits would
/// cost each paragraph their number in time and memory.
const MAX_TABS: usize = 64;

/// What a combination of a paragraph style and a list level is kept by: the style and
/// whether it names the list, where the level comes from and the table layer below the
/// style.
pub(super) type CombinationKey = ((Option<usize>, bool), LayerSource, Option<u64>);

impl Formats<'_> {
    /// Combines the levels of the hierarchy for a paragraph whose style has the index
    /// `style` and whose own properties are `direct`.
    pub(super) fn resolve_paragraph(
        &mut self,
        style: Option<usize>,
        direct: &ParagraphProperties,
        table: Option<&TableText>,
    ) -> ParagraphFormat {
        let document = self.document;
        let base = self.paragraph_base(style, table);
        let mark_deleted = direct.mark.deleted == Some(true);
        let direct = ParagraphLevel::of(direct);
        let style_id = style
            .and_then(|index| document.styles.styles.get(index))
            .map(|style| Arc::clone(&style.id));

        let (list, below_direct) = match self.list(&base, &direct) {
            Some((
                list,
                InstanceLevel {
                    layer: Some(layer), ..
                },
            )) => {
                let named_by_style = !direct.gives_list();
                let combined = self.combination((style, named_by_style), &base, &layer, table);
                (Some(list), combined)
            }
            Some((list, _)) => (Some(list), base),
            None => (None, base),
        };
        let mut effect = ParagraphLevel::clone(&below_direct);
        effect.overlay(&direct);
        let mut format = effect.format(style_id, list);
        format.mark_deleted = mark_deleted;
        format
    }

    /// What the list level of a paragraph whose style has the index `style` and whose
    /// own properties are `direct` gives to its label: none when the paragraph is not a
    /// list item, `Some(None)` when the level gives the label nothing.
    pub(super) fn label_level(
        &mut self,
        style: Option<usize>,
        direct: &ParagraphProperties,
    ) -> Option<Option<Arc<CharacterLevel>>> {
        let document = self.document;
        let defaults = self.paragraph_defaults();
        let base = match style {
            Some(index) => self.paragraphs.level(document, index, &defaults),
            None => defaults,
        };
        let direct = ParagraphLevel::of(direct);
        let (_, level) = self.list(&base, &direct)?;
        Some(level.label)
    }

    /// The definition the list instance `instance` uses, after a numbering style's
    /// link, as paragraphs resolve it; none when there is no such instance or definition.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn list_definition(&mut self, instance: i64) -> Option<i64> {
        self.instance(instance)?.definition
    }

    /// The defaults, with what the table style gives a paragraph in a cell laid over them
    /// (`table`), and the paragraph style at `style` with the styles it is based on laid
    /// over that; worked out once per style and table text. In a cell, a left
    /// justification that the paragraph style takes from the default paragraph style may
    /// give way to the table style's (`Formats::table_style_wins`,
    /// `Formats::takes_from_default_style`).
    fn paragraph_base(
        &mut self,
        style: Option<usize>,
        table: Option<&TableText>,
    ) -> Arc<ParagraphLevel> {
        let document = self.document;
        let defaults = self.paragraph_defaults();
        let Some(table) = table else {
            return match style {
                Some(index) => self.paragraphs.level(document, index, &defaults),
                None => defaults,
            };
        };
        let root = Arc::clone(self.cell_paragraphs.entry(table.id).or_insert_with(|| {
            let mut root = ParagraphLevel::clone(&defaults);
            root.overlay(&table.paragraph);
            root.settle();
            Arc::new(root)
        }));
        let Some(index) = style else {
            return root;
        };
        if let Some(level) = self.cell_levels.get(&(table.id, index)) {
            return Arc::clone(level);
        }
        // The style's chain, worked out once for every table text, laid over this one: its
        // cleared stops clear the table text's (#76). The same as laying the chain over the
        // root style by style, except where a level would keep only some of the stops
        // (MAX_TABS set and as many cleared): when the chain clears more than that, or the
        // table text's stops and the chain's together set more, the stops kept may differ.
        #[cfg(test)]
        let reads = self.paragraph_chains.reads;
        let chain = self
            .paragraph_chains
            .level(document, index, &ParagraphLevel::default());
        #[cfg(test)]
        {
            self.work.cell_style_reads += self.paragraph_chains.reads - reads;
            self.work.cell_levels += 1;
        }
        let mut level = ParagraphLevel::clone(&root);
        level.overlay(&chain);
        level.settle();
        // Strict documents write `start` where Transitional ones write `left`.
        let left = matches!(
            level.justification,
            Some(Justification::Left | Justification::Start)
        );
        if left
            && table.paragraph.justification.is_some()
            && self.table_style_wins()
            && self.takes_from_default_style(index, GivingWay::Justification)
        {
            level.justification = table.paragraph.justification;
        }
        let level = Arc::new(level);
        if self.cell_levels.len() >= MAX_CELL_LEVELS {
            self.cell_levels.clear();
        }
        self.cell_levels
            .insert((table.id, index), Arc::clone(&level));
        level
    }

    /// Whether the paragraph style at `style` gives paragraphs another justification than
    /// `parent`, the style it is based on, each with the styles it is based on.
    pub(super) fn changes_justification(&mut self, style: usize, parent: usize) -> bool {
        let document = self.document;
        let [style, parent] = [style, parent].map(|index| {
            self.paragraph_chains
                .level(document, index, &ParagraphLevel::default())
        });
        style.justification != parent.justification
    }

    /// What the document defaults give to paragraphs.
    fn paragraph_defaults(&mut self) -> Arc<ParagraphLevel> {
        let document = self.document;
        Arc::clone(self.paragraph_defaults.get_or_insert_with(|| {
            let mut defaults = ParagraphLevel::of(
                &crate::model::Styles::new(document).default_paragraph_properties(),
            );
            defaults.settle();
            Arc::new(defaults)
        }))
    }

    /// `base`, the defaults with the paragraph style at `style` laid over them, with the
    /// layer of a list level laid over that. Where the style gives the list and its level
    /// (`named_by_style`), what it gives for the indentation itself comes before the level's
    /// (`ParagraphLevel::above_list`). Kept for the next paragraph of that style
    /// and level, whichever instance of the definition it is in, as long as the cache
    /// has room: a combination costs a merge of tab stops.
    fn combination(
        &mut self,
        (style, named_by_style): (Option<usize>, bool),
        base: &ParagraphLevel,
        layer: &SourcedLayer,
        table: Option<&TableText>,
    ) -> Arc<ParagraphLevel> {
        let key = (
            (style, named_by_style),
            layer.source,
            table.map(|table| table.id),
        );
        if let Some(combined) = self.combinations.get(&key) {
            return Arc::clone(combined);
        }
        #[cfg(test)]
        {
            self.work.combinations += 1;
        }
        let mut combined = base.clone();
        combined.overlay_list(&layer.layer);
        if named_by_style {
            combined.indentation.overlay(&base.above_list);
        }
        combined.settle();
        let combined = Arc::new(combined);
        if self.combinations.len() >= MAX_COMBINATIONS {
            self.combinations.clear();
        }
        self.combinations.insert(key, Arc::clone(&combined));
        combined
    }

    /// The list a paragraph is an item of, and what its level gives to the paragraph.
    /// The instance and the level are properties of their own, each from the last level
    /// that gives it, as Word keeps them. Without a level in direct formatting, the level
    /// is the one the style hierarchy writes, else 0, whether or not a level of the list
    /// names the paragraph style in its `w:pStyle`. Word's renders show it: of case 04 of
    /// word-rules/E-list-level-inherit.docx, for a level the style writes, and of cases
    /// 01 and 02 of word-rules/E-list-level-linked-no-level.docx, for a style that writes
    /// none. MS-OI29500 §17.3.1.19(a) says only that Word does not ignore a level in a
    /// style's `w:numPr` and behaves unpredictably with one.
    /// Instance 0 is no list, even when a `w:num` has that id (ECMA-376 §17.9.18).
    fn list(
        &mut self,
        base: &ParagraphLevel,
        direct: &ParagraphLevel,
    ) -> Option<(ListFormat, InstanceLevel)> {
        let instance = direct
            .list_instance
            .or(base.list_instance)
            .filter(|&id| id != 0)?;
        let found = self.instance(instance)?;
        // Word deviates from ECMA-376 §17.9.23, which takes the level whose w:pStyle
        // names the paragraph style: see case 04 of word-rules/E-list-level-inherit.docx,
        // cases 01 and 02 of word-rules/E-list-level-linked-no-level.docx and Word's
        // references of them.
        let written_level = direct.list_level.or(base.list_level);
        let level_number = usize::try_from(written_level.unwrap_or(0))
            .ok()
            .filter(|&level| level <= 8)?;
        let level = self.instance_level(instance, &found, level_number);
        let list = ListFormat {
            instance,
            definition: found.definition,
            level_number,
            start: level.start,
        };
        Some((list, level))
    }

    /// The list instance `instance` and the definition whose levels it uses, worked out
    /// once per instance; none when the document has no such instance.
    fn instance(&mut self, instance: i64) -> Option<Arc<InstanceDefinition>> {
        if let Some(found) = self.instances.get(&instance) {
            return found.clone();
        }
        let document = self.document;
        let found = document.numbering().instance(instance).map(|num| {
            let definition = num
                .definition_id()
                .and_then(|id| self.linked_definition(id));
            let shared = definition
                .map(|id| self.definition_levels(id))
                .unwrap_or_default();
            Arc::new(InstanceDefinition { definition, shared })
        });
        self.instances.insert(instance, found.clone());
        found
    }

    /// The definition whose levels apply for the definition `id` an instance names:
    /// through `w:numStyleLink`, the numbering style's instance's definition (ECMA-376
    /// §17.9.21), reading only the style's `w:numPr`. None when there is no such
    /// definition or the link leads nowhere, comes back to a definition on the way, or
    /// names a style whose children Word ignores.
    ///
    /// The outcome is kept for every definition on the way, so that each definition's
    /// link is read once; a definition's outcome is the outcome of the one it links to,
    /// whichever definition the walk started from.
    fn linked_definition(&mut self, id: i64) -> Option<i64> {
        let document = self.document;
        let numbering = document.numbering();
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(id);
        let linked = loop {
            let Some(at) = current else {
                break None;
            };
            if let Some(linked) = self.links.get(&at) {
                break *linked;
            }
            if !seen.insert(at) {
                break None;
            }
            path.push(at);
            #[cfg(test)]
            {
                self.work.links += 1;
            }
            let Some(definition) = numbering.definition(at) else {
                break None;
            };
            let Some(link) = definition.numbering_style_link() else {
                break Some(at);
            };
            if IGNORED_STYLES.contains(&link) {
                break None;
            }
            current = style_index(document, link, StyleKind::Numbering)
                .and_then(|index| self.numbering_style_instance(index))
                // Instance 0 is no list (ECMA-376 §17.9.18), even when a `w:num` has
                // that id.
                .filter(|&instance| instance != 0)
                .and_then(|instance| numbering.instance(instance))
                .and_then(|instance| instance.definition_id());
        };
        for at in path {
            self.links.insert(at, linked);
        }
        linked
    }

    /// The list instance a numbering style names in its `w:numPr`, read once per style:
    /// reading it walks the style's `w:pPr`, which can be large.
    fn numbering_style_instance(&mut self, index: usize) -> Option<i64> {
        if let Some(instance) = self.numbering_styles.get(&index) {
            return *instance;
        }
        #[cfg(test)]
        {
            self.work.numbering_styles += 1;
        }
        let document = self.document;
        let instance = document.styles.styles.get(index).and_then(|style| {
            let style = document.element(style.element);
            let p_pr = style
                .children_through_alternates(document.names.mc)
                .find(|child| child.is(&document.names.w, "pPr"))?;
            crate::docx::properties::numbering_of(p_pr, &document.names)?.instance
        });
        self.numbering_styles.insert(index, instance);
        instance
    }

    /// The start of each level of the definition `id`, worked out once and shared by
    /// every instance that uses it. The levels are parsed and
    /// dropped: what a level gives to paragraphs and to their labels is kept only for
    /// the levels paragraphs use ([`level_gives`](Self::level_gives)).
    fn definition_levels(&mut self, id: i64) -> Arc<DefinitionLevels> {
        if let Some(levels) = self.definitions.get(&id) {
            return Arc::clone(levels);
        }
        #[cfg(test)]
        {
            self.work.definitions += 1;
        }
        let document = self.document;
        let mut levels: [Option<DefinitionLevel>; 9] = Default::default();
        let written = document
            .numbering()
            .definition(id)
            .map(|definition| definition.levels())
            .unwrap_or_default();
        for level in written {
            if let Some(slot) = levels.get_mut(level.level()) {
                *slot = Some(DefinitionLevel {
                    start: level.start(),
                });
            }
        }
        let levels = Arc::new(DefinitionLevels { levels });
        self.definitions.insert(id, Arc::clone(&levels));
        levels
    }

    /// What level `number` of the instance `instance` gives to paragraphs and to their
    /// labels, with the instance's override applied, and the number it starts from, worked
    /// out once per instance and level that a paragraph uses. Only the instance's first
    /// override of that level is read, and none when the instance's definition does not
    /// exist: such an instance is a list without levels. Without a replacement level the
    /// entry shares the definition's.
    fn instance_level(
        &mut self,
        instance: i64,
        found: &InstanceDefinition,
        number: usize,
    ) -> InstanceLevel {
        if let Some(level) = self.instance_levels.get(&(instance, number)) {
            return level.clone();
        }
        if found.definition.is_none() {
            return InstanceLevel::default();
        }
        let document = self.document;
        let base = found.shared.levels.get(number).and_then(Option::as_ref);
        let override_ = document
            .numbering()
            .instance(instance)
            .and_then(|num| num.override_of(number));
        // An override's own level replaces the definition's, but Word ignores its start
        // and restart (MS-OI29500 §17.9.25(b), §17.9.10(b)).
        let (layer, label) = match override_.as_ref().and_then(|over| over.definition()) {
            Some(replacement) => {
                #[cfg(test)]
                {
                    self.work.replacements += 1;
                }
                let layer = ListLayer::of(replacement, number).map(|layer| SourcedLayer {
                    source: LayerSource::Override(instance, number),
                    layer,
                });
                (
                    layer,
                    CharacterLevel::of_label(replacement.run_properties()),
                )
            }
            None if base.is_some() => match found.definition {
                Some(definition) => {
                    let gives = self.level_gives(definition, number);
                    let layer = gives.layer.map(|layer| SourcedLayer {
                        source: LayerSource::Definition(definition, number),
                        layer,
                    });
                    (layer, gives.label)
                }
                None => (None, None),
            },
            None => (None, None),
        };
        let start = override_
            .as_ref()
            .and_then(|over| over.start())
            .or_else(|| base.and_then(|base| base.start))
            .unwrap_or(0);
        let level = InstanceLevel {
            layer,
            start,
            label,
        };
        self.instance_levels
            .insert((instance, number), level.clone());
        level
    }

    /// What level `number` of the definition `definition` gives to paragraphs and to
    /// their labels, worked out once per definition and level that a paragraph uses.
    fn level_gives(&mut self, definition: i64, number: usize) -> LevelGives {
        if let Some(gives) = self.level_layers.get(&(definition, number)) {
            return gives.clone();
        }
        #[cfg(test)]
        {
            self.work.level_layers += 1;
        }
        let level = self
            .document
            .numbering()
            .definition(definition)
            .and_then(|definition| definition.level(number));
        let gives = LevelGives {
            layer: level
                .as_ref()
                .and_then(|level| ListLayer::of(level, number)),
            label: level
                .as_ref()
                .and_then(|level| CharacterLevel::of_label(level.run_properties())),
        };
        self.level_layers
            .insert((definition, number), gives.clone());
        gives
    }
}

/// The level that applies to a list item: the level `list` names of the definition it
/// names, or the replacement in the instance's first override of that level, which
/// keeps the definition's start and restart (MS-OI29500 §17.9.25(b), §17.9.10(b)).
pub(crate) fn list_level(document: &Document, list: &ListFormat) -> Option<ListLevel> {
    let numbering = document.numbering();
    let base = numbering
        .definition(list.definition?)
        .and_then(|definition| definition.level(list.level_number));
    let replacement = numbering
        .instance(list.instance)
        .and_then(|instance| instance.override_of(list.level_number))
        .and_then(|over| over.definition().cloned());
    match replacement {
        Some(mut replacement) => {
            replacement.level = list.level_number;
            replacement.start = base.as_ref().and_then(ListLevel::start);
            replacement.restart = base.as_ref().and_then(ListLevel::restart);
            Some(replacement)
        }
        None => base,
    }
}

/// What a level of a list instance gives to paragraphs and to their labels, with the
/// instance's override, and the number it starts from.
#[derive(Clone, Debug, Default)]
pub(super) struct InstanceLevel {
    layer: Option<SourcedLayer>,
    start: i64,
    label: Option<Arc<CharacterLevel>>,
}

/// What a level of a list definition gives to paragraphs and to their labels.
#[derive(Clone, Debug, Default)]
pub(super) struct LevelGives {
    layer: Option<Arc<ListLayer>>,
    label: Option<Arc<CharacterLevel>>,
}

/// What a list level gives to paragraphs, and where it comes from.
#[derive(Clone, Debug)]
pub(super) struct SourcedLayer {
    source: LayerSource,
    layer: Arc<ListLayer>,
}

/// Where what a list level gives to paragraphs comes from: a level of a definition,
/// which every instance of the definition without an override of that level shares, or
/// the replacement in an instance's override of a level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum LayerSource {
    /// The definition and the level.
    Definition(i64, usize),
    /// The instance and the level.
    Override(i64, usize),
}

/// What the resolver keeps of the levels of a list definition, 0 to 8.
#[derive(Debug, Default)]
pub(super) struct DefinitionLevels {
    levels: [Option<DefinitionLevel>; 9],
}

/// What the resolver keeps of a level of a list definition.
#[derive(Debug)]
struct DefinitionLevel {
    /// Its `w:start`.
    start: Option<i64>,
}

/// The definition a list instance uses, after a numbering style's link, and its levels.
#[derive(Debug)]
pub(super) struct InstanceDefinition {
    /// None when there is no such definition or the link leads nowhere.
    definition: Option<i64>,
    shared: Arc<DefinitionLevels>,
}

/// What a list level gives to its paragraphs: Word takes only the alignment, the
/// indentation and the tab stops of its `w:pPr` (MS-OI29500 §17.9.22(b)).
#[derive(Debug)]
pub(super) struct ListLayer {
    justification: Option<Justification>,
    indentation: Indentation,
    tabs: Tabs,
}

impl ListLayer {
    /// What `level`, the level `number` of its list, gives; none when it gives nothing.
    /// Word ignores the paragraph properties of a level whose template shows the number of
    /// a deeper one, as it ignores the template, and saves the level without them
    /// (`word-rules/E-list-template-deeper.docx`, #900). The document has indents only: for
    /// the alignment and the tab stops it is a hypothesis. The level Word saves has a tab
    /// stop of its own at 360 twips, which is not given here.
    fn of(level: &ListLevel, number: usize) -> Option<Arc<Self>> {
        if level.shows_deeper_than(number) {
            return None;
        }
        let properties = level.paragraph_properties();
        let layer = Self {
            justification: properties.justification,
            indentation: Indentation::of(properties),
            tabs: Tabs::of(&properties.tabs),
        };
        let gives = layer.justification.is_some()
            || !layer.indentation.is_empty()
            || !layer.tabs.stops.is_empty();
        gives.then(|| Arc::new(layer))
    }
}

/// Space above or below a paragraph as Word lays it out: none when nothing gives it, and
/// none for a negative value. Word lays out w:before and w:after of -1 as it does 0, in
/// place of a style's spacing (`word-rules/E-value-spacing-minus-one.docx`, #694), and
/// [MS-DOC]'s sprmPDyaBefore and sprmPDyaAfter have no negative values.
fn space_in_effect(space: Option<Pt>) -> Pt {
    Pt(space.map_or(0.0, |space| space.0.max(0.0)))
}

/// Line spacing as Word reads it: `w:line` with its sign, as [MS-DOC]'s LSPD keeps it.
/// A negative value is a height of its size, exactly that for `auto` and `atLeast` and at
/// least that for `exact`; Word saves the last two so, with the rules swapped
/// (`word-rules/E-value-line-negative.docx`, #693).
fn as_word_reads(line: LineSpacing) -> LineSpacing {
    match line {
        // A multiple counts 240 twips, 12 pt, to a line.
        LineSpacing::Multiple(factor) if factor < 0.0 => LineSpacing::Exact(Pt(-factor * 12.0)),
        LineSpacing::Exact(height) if height.0 < 0.0 => LineSpacing::AtLeast(Pt(-height.0)),
        LineSpacing::AtLeast(height) if height.0 < 0.0 => LineSpacing::Exact(Pt(-height.0)),
        line => line,
    }
}

/// The indentation one level gives.
#[derive(Clone, Copy, Debug, Default)]
struct Indentation {
    start: Option<Pt>,
    end: Option<Pt>,
    /// Negative for a hanging indent.
    first_line: Option<Pt>,
    /// Character units, hundredths; 0 cancels those of lower levels (MS-OI29500
    /// §17.3.1.12(a)).
    start_chars: Option<i64>,
    end_chars: Option<i64>,
    first_line_chars: Option<i64>,
}

impl Indentation {
    /// The indentation of one `w:ind`: a hanging indent wins over a first line indent,
    /// and character units over points (ECMA-376 §17.3.1.12).
    fn of(properties: &ParagraphProperties) -> Self {
        let Some(ind) = &properties.indentation else {
            return Self::default();
        };
        Self {
            start: ind.start,
            end: ind.end,
            first_line: ind.hanging.map(|hanging| Pt(-hanging.0)).or(ind.first_line),
            start_chars: ind.start_chars,
            end_chars: ind.end_chars,
            first_line_chars: ind
                .hanging_chars
                // A value the file gives as i64::MIN has no negative; it saturates.
                .map(i64::saturating_neg)
                .or(ind.first_line_chars),
        }
    }

    fn is_empty(&self) -> bool {
        self.start.is_none()
            && self.end.is_none()
            && self.first_line.is_none()
            && self.start_chars.is_none()
            && self.end_chars.is_none()
            && self.first_line_chars.is_none()
    }

    fn overlay(&mut self, above: &Self) {
        overwrite(&mut self.start, above.start);
        overwrite(&mut self.end, above.end);
        overwrite(&mut self.first_line, above.first_line);
        overwrite(&mut self.start_chars, above.start_chars);
        overwrite(&mut self.end_chars, above.end_chars);
        overwrite(&mut self.first_line_chars, above.first_line_chars);
    }
}

/// What one level of the hierarchy gives to a paragraph, or what several give together.
#[derive(Clone, Debug, Default)]
pub(super) struct ParagraphLevel {
    flags: [Option<bool>; ParagraphFlag::COUNT],
    justification: Option<Justification>,
    indentation: Indentation,
    before: Option<Pt>,
    after: Option<Pt>,
    /// Line units, hundredths; 0 cancels those of lower levels.
    before_lines: Option<i64>,
    after_lines: Option<i64>,
    before_auto: Option<bool>,
    after_auto: Option<bool>,
    line: Option<LineSpacing>,
    /// top, bottom, start, end, between, bar.
    borders: [Option<Border>; 6],
    shading: Option<Shading>,
    tabs: Tabs,
    outline_level: Option<i64>,
    list_instance: Option<i64>,
    list_level: Option<i64>,
    /// The indentation that the style naming the list or its level (`gives_list`) gives
    /// itself, with that of the styles based on it laid over it; of no use where no style
    /// names a list. In Word it comes before the list level's, attribute by attribute:
    /// `ListBullet` in business/letter-cfpb-validation-notice.docx takes its left indent
    /// from the style and the hanging one, which the style does not give, from the level.
    /// What the naming style inherits does not come before it: `Listcheckbox` there, based
    /// on `ListBullet` with a list of its own, has its level's. Hypotheses until a Word
    /// render: what a style based on the naming one gives counts as the naming one's, as
    /// LibreOffice reads it too (its `testParaListRightIndent.docx`); and a style that gives
    /// only another level of the same list, as `Heading3` of
    /// business/contract-usds-agile-task-order.docx does, has that level's indents and not
    /// those of the style it is based on.
    above_list: Indentation,
    frame: Option<Frame>,
}

impl ParagraphLevel {
    /// What a table style's `w:pPr` gives: all but a list, which only paragraphs and
    /// their styles give in the hierarchy (ECMA-376 Part 1, §17.7.2, puts numbering above
    /// table styles); taking none from a table style is our choice.
    pub(super) fn of_table_style(properties: &ParagraphProperties) -> Self {
        Self {
            list_instance: None,
            list_level: None,
            ..Self::of(properties)
        }
    }

    /// Whether this names a list or a level of one. The level alone counts as both: Word
    /// saves a paragraph that gives only `w:ilvl` with the `w:numId` of its style's list
    /// added (case 03 of word-rules/E-list-level-inherit.docx, in resaved/).
    fn gives_list(&self) -> bool {
        self.list_instance.is_some() || self.list_level.is_some()
    }

    /// What one `w:pPr` gives.
    pub(super) fn of(properties: &ParagraphProperties) -> Self {
        let flags = [
            properties.keep_next,
            properties.keep_lines,
            properties.page_break_before,
            properties.widow_control,
            properties.suppress_line_numbers,
            properties.suppress_auto_hyphens,
            properties.contextual_spacing,
            properties.mirror_indents,
            properties.word_wrap,
            properties.right_to_left,
            properties.snap_to_grid,
        ];
        let mut level = Self {
            flags,
            justification: properties.justification,
            indentation: Indentation::of(properties),
            shading: properties.shading,
            tabs: Tabs::of(&properties.tabs),
            outline_level: properties.outline_level,
            list_instance: properties
                .numbering
                .and_then(|numbering| numbering.instance),
            list_level: properties.numbering.and_then(|numbering| numbering.level),
            frame: properties.frame,
            ..Self::default()
        };
        level.above_list = level.indentation;
        if let Some(spacing) = &properties.spacing {
            level.before = spacing.before;
            level.after = spacing.after;
            level.before_lines = spacing.before_lines;
            level.after_lines = spacing.after_lines;
            level.before_auto = spacing.before_auto;
            level.after_auto = spacing.after_auto;
            level.line = spacing.line;
        }
        if let Some(borders) = &properties.borders {
            level.borders = [
                borders.top,
                borders.bottom,
                borders.start,
                borders.end,
                borders.between,
                borders.bar,
            ];
        }
        level
    }

    /// Lays what a list level gives over this level.
    fn overlay_list(&mut self, layer: &ListLayer) {
        overwrite(&mut self.justification, layer.justification);
        self.indentation.overlay(&layer.indentation);
        self.tabs = self.tabs.overlay(&layer.tabs);
    }

    /// The format in effect once every level is laid over the others.
    fn format(&self, style: Option<Arc<str>>, list: Option<ListFormat>) -> ParagraphFormat {
        let mut flags = [false; ParagraphFlag::COUNT];
        for (index, slot) in flags.iter_mut().enumerate() {
            let default = [
                ParagraphFlag::WidowControl,
                ParagraphFlag::WordWrap,
                ParagraphFlag::SnapToGrid,
            ]
            .iter()
            .any(|flag| *flag as usize == index);
            *slot = self.flags.get(index).copied().flatten().unwrap_or(default);
        }
        // A character or line unit other than 0 wins over points, whichever level gives
        // the points (MS-OI29500 §17.3.1.12(b), §17.3.1.33(a)).
        let units = |value: Option<i64>| value.filter(|&value| value != 0);
        let [top, bottom, start, end, between, bar] = self.borders;
        let tabs = Arc::clone(&self.tabs.set);
        // Word gives the outline level of its built-in headings by their style ids.
        let heading = style
            .as_deref()
            .and_then(|id| id.strip_prefix("Heading"))
            .filter(|number| number.len() == 1)
            .and_then(|number| number.parse::<u8>().ok())
            .filter(|number| (1..=9).contains(number))
            .map(|number| i64::from(number - 1));
        let outline_level = heading
            .or(self.outline_level)
            .and_then(|level| u8::try_from(level).ok())
            .filter(|&level| level <= 8);
        ParagraphFormat {
            style,
            justification: self.justification.unwrap_or(Justification::Start),
            start_indent: self.indentation.start.unwrap_or(Pt(0.0)),
            end_indent: self.indentation.end.unwrap_or(Pt(0.0)),
            first_line_indent: self.indentation.first_line.unwrap_or(Pt(0.0)),
            start_indent_chars: units(self.indentation.start_chars),
            end_indent_chars: units(self.indentation.end_chars),
            first_line_indent_chars: units(self.indentation.first_line_chars),
            before_spacing: space_in_effect(self.before),
            after_spacing: space_in_effect(self.after),
            before_spacing_lines: units(self.before_lines),
            after_spacing_lines: units(self.after_lines),
            before_auto_spacing: self.before_auto.unwrap_or(false),
            after_auto_spacing: self.after_auto.unwrap_or(false),
            line_spacing: self
                .line
                .map(as_word_reads)
                .unwrap_or(LineSpacing::Multiple(1.0)),
            flags,
            borders: ParagraphBorders {
                top,
                bottom,
                start,
                end,
                between,
                bar,
            },
            shading: self.shading,
            tabs,
            outline_level,
            list,
            frame: self.frame,
            mark_deleted: false,
        }
    }
}

impl Layer for ParagraphLevel {
    fn of_style(document: &Document, index: usize) -> Self {
        let mut level = document
            .styles
            .styles
            .get(index)
            .map(|style| {
                Self::of(&crate::model::Style::from_data(document, style).paragraph_properties())
            })
            .unwrap_or_default();
        let left = |justification: Option<Justification>| {
            matches!(
                justification,
                Some(Justification::Left | Justification::Start)
            )
        };
        if left(level.justification) && drops_values_equal_to_defaults(document, index) {
            // Left is the justification when the defaults give none.
            let defaults = crate::model::Styles::new(document).default_paragraph_properties();
            let below = Self::of(&defaults).justification;
            if below.is_none() || left(below) {
                level.justification = None;
            }
        }
        level
    }

    fn overlay(&mut self, above: &Self) {
        for (slot, value) in self.flags.iter_mut().zip(above.flags) {
            overwrite(slot, value);
        }
        overwrite(&mut self.justification, above.justification);
        self.indentation.overlay(&above.indentation);
        overwrite(&mut self.before, above.before);
        overwrite(&mut self.after, above.after);
        overwrite(&mut self.before_lines, above.before_lines);
        overwrite(&mut self.after_lines, above.after_lines);
        overwrite(&mut self.before_auto, above.before_auto);
        overwrite(&mut self.after_auto, above.after_auto);
        overwrite(&mut self.line, above.line);
        for (slot, border) in self.borders.iter_mut().zip(above.borders) {
            overwrite(slot, border);
        }
        overwrite(&mut self.shading, above.shading);
        self.tabs = self.tabs.overlay(&above.tabs);
        overwrite(&mut self.outline_level, above.outline_level);
        if above.gives_list() {
            self.above_list = above.above_list;
        } else {
            self.above_list.overlay(&above.indentation);
        }
        overwrite(&mut self.list_instance, above.list_instance);
        overwrite(&mut self.list_level, above.list_level);
        overwrite(&mut self.frame, above.frame);
    }

    /// Once nothing lies below, a cleared stop has nothing left to remove.
    fn settle(&mut self) {
        self.tabs = self.tabs.without_clears();
    }
}

/// Tab stops set and cleared, by position, one per position. A cleared stop stays, to
/// remove the stop a lower level sets at its position, until nothing lies below.
#[derive(Clone, Debug, Default)]
struct Tabs {
    stops: Arc<[TabStop]>,
    /// The set stops among `stops`: those in effect once nothing lies below. The same
    /// list when none is cleared.
    set: Arc<[TabStop]>,
}

impl Tabs {
    /// The stops of one `w:tabs`, the last of several at one position winning.
    fn of(tabs: &[TabStop]) -> Self {
        let mut sorted = tabs.to_vec();
        // A stable sort keeps stops at one position in the order written.
        sorted.sort_by(|a, b| a.position.0.total_cmp(&b.position.0));
        let mut unique: Vec<TabStop> = Vec::with_capacity(sorted.len());
        for tab in sorted {
            match unique.last_mut() {
                Some(last) if last.position == tab.position => *last = tab,
                _ => unique.push(tab),
            }
        }
        let mut bounded = Bounded::default();
        for tab in unique {
            bounded.push(tab);
        }
        Self::new(bounded.stops)
    }

    fn new(stops: Vec<TabStop>) -> Self {
        let stops: Arc<[TabStop]> = stops.into();
        let set = if stops.iter().any(is_cleared) {
            stops
                .iter()
                .filter(|tab| !is_cleared(tab))
                .copied()
                .collect()
        } else {
            Arc::clone(&stops)
        };
        Self { stops, set }
    }

    /// These stops with `above` laid over them: the stops add up, a stop at a position
    /// replaces the one below it, and a cleared one removes it (ECMA-376 §17.3.1.38).
    /// Both lists are by position, so one pass merges and bounds them; a level without
    /// stops costs nothing.
    fn overlay(&self, above: &Tabs) -> Tabs {
        if above.stops.is_empty() {
            return self.clone();
        }
        if self.stops.is_empty() {
            return above.clone();
        }
        let mut below = self.stops.iter().copied().peekable();
        let mut merged = Bounded::default();
        for tab in above.stops.iter() {
            while let Some(lower) = below.next_if(|lower| lower.position.0 < tab.position.0) {
                merged.push(lower);
            }
            below.next_if(|lower| lower.position.0 == tab.position.0);
            merged.push(*tab);
        }
        for lower in below {
            merged.push(lower);
        }
        Tabs::new(merged.stops)
    }

    /// The stops without the cleared ones, for when nothing lies below.
    fn without_clears(&self) -> Tabs {
        Tabs {
            stops: Arc::clone(&self.set),
            set: Arc::clone(&self.set),
        }
    }
}

/// Stops pushed by position, of which it keeps those at the lowest positions: at most
/// [`MAX_TABS`] set and as many cleared.
#[derive(Default)]
struct Bounded {
    stops: Vec<TabStop>,
    set: usize,
    cleared: usize,
}

impl Bounded {
    fn push(&mut self, tab: TabStop) {
        let count = if is_cleared(&tab) {
            &mut self.cleared
        } else {
            &mut self.set
        };
        if *count < MAX_TABS {
            *count += 1;
            self.stops.push(tab);
        }
    }
}

fn is_cleared(tab: &TabStop) -> bool {
    tab.kind == Some(TabKind::Clear)
}

//! The two walks over the IR: [`Check`] for `Document::validate` and [`Clamp`] for
//! `Document::clamp`. The structs implement both through `ir_struct!`, which visits
//! every field; the values at the leaves are here.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use officewright_core::{Color, PageSize, Pt};

use super::macros::no_rules;
use super::{Crop, Document, ImageId};
use crate::report::{LayoutReport, Location, ReportKind, Step};
use crate::{Error, Result};

/// A part of the IR that `Document::validate` checks: lengths are finite numbers, ids
/// belong to the document, and the rules of the IR hold.
pub(crate) trait Check {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()>;
}

/// A part of the IR in which `Document::clamp` brings values within Word's limits.
pub(crate) trait Clamp {
    fn clamp(&mut self, clamper: &mut Clamper);
}

/// How deep tables in tables may nest: a table in a table is at depth 2. Each level of
/// nesting takes three XML elements in a DOCX, so documents within the DOCX reader's
/// default limit of 256 nested elements nest tables less deep than this.
pub const MAX_TABLE_DEPTH: usize = 100;

/// The state of a `Document::validate` walk.
pub(crate) struct Checker<'a> {
    document: &'a Document,
    location: Location,
    /// Whether the walk is inside the stored result of a field.
    in_field_result: bool,
    /// How many tables the walk is inside.
    table_depth: usize,
    /// Whether the walk is inside a note or the separators of notes.
    in_note: bool,
    /// When the walk is inside a text box, whether it was inside the stored result of a
    /// field where it entered the box.
    text_box: Option<bool>,
    /// The crops of the pictures checked so far, each with its image.
    crops: Vec<(ImageId, Crop)>,
}

impl<'a> Checker<'a> {
    pub(crate) fn new(document: &'a Document) -> Self {
        Self {
            document,
            location: Location::default(),
            in_field_result: false,
            table_depth: 0,
            in_note: false,
            text_box: None,
            crops: Vec::new(),
        }
    }

    pub(crate) fn document(&self) -> &'a Document {
        self.document
    }

    /// Steps into a field of the value being checked.
    pub(crate) fn enter(&mut self, field: &'static str) {
        self.location.push(Step::Field(field));
    }

    /// Steps back out of the field last entered.
    pub(crate) fn leave(&mut self) {
        self.location.pop();
    }

    /// Steps into an entry of the list being checked.
    pub(crate) fn enter_index(&mut self, index: usize) {
        self.location.push(Step::Index(index));
    }

    /// Checks a field.
    pub(crate) fn visit<T: Check + ?Sized>(
        &mut self,
        field: &'static str,
        value: &T,
    ) -> Result<()> {
        self.enter(field);
        value.check(self)?;
        self.leave();
        Ok(())
    }

    pub(crate) fn in_field_result(&self) -> bool {
        self.in_field_result
    }

    pub(crate) fn set_in_field_result(&mut self, value: bool) {
        self.in_field_result = value;
    }

    pub(crate) fn in_note(&self) -> bool {
        self.in_note
    }

    pub(crate) fn set_in_note(&mut self, value: bool) {
        self.in_note = value;
    }

    /// Steps into a table, failing when that nests tables deeper than
    /// [`MAX_TABLE_DEPTH`].
    pub(crate) fn enter_table(&mut self) -> Result<()> {
        if self.table_depth >= MAX_TABLE_DEPTH {
            return Err(Error::NestingTooDeep {
                location: self.location.clone(),
                limit: MAX_TABLE_DEPTH,
            });
        }
        self.table_depth += 1;
        Ok(())
    }

    /// Steps back out of the table last entered.
    pub(crate) fn leave_table(&mut self) {
        self.table_depth = self.table_depth.saturating_sub(1);
    }

    /// Steps into a text box, failing when the walk is in one already: Word holds no text
    /// box in another, and refusing one keeps the walk from recursing deeply. The box's
    /// paragraphs are a story of their own, so their fields may be inside the stored
    /// result of a field that holds the box.
    pub(crate) fn enter_text_box(&mut self) -> Result<()> {
        if self.text_box.is_some() {
            return Err(self.error("a text box inside a text box; Word holds none"));
        }
        self.text_box = Some(self.in_field_result);
        self.in_field_result = false;
        Ok(())
    }

    /// Steps back out of the text box entered.
    pub(crate) fn leave_text_box(&mut self) {
        if let Some(in_field_result) = self.text_box.take() {
            self.in_field_result = in_field_result;
        }
    }

    /// Notes that a picture shows `crop` of `image`.
    pub(crate) fn add_crop(&mut self, image: ImageId, crop: Crop) {
        self.crops.push((image, crop));
    }

    /// The crops of the pictures checked, each with its image, in the order of the document.
    pub(crate) fn into_crops(self) -> Vec<(ImageId, Crop)> {
        self.crops
    }

    /// The error for a problem with the value being checked.
    pub(crate) fn error(&self, problem: impl Into<String>) -> Error {
        Error::InvalidDocument {
            location: self.location.clone(),
            problem: problem.into(),
        }
    }
}

/// The state of a `Document::clamp` walk.
#[derive(Default)]
pub(crate) struct Clamper {
    location: Location,
    report: LayoutReport,
    /// How many tables the walk is inside.
    table_depth: usize,
    /// Whether the walk is inside a text box.
    in_text_box: bool,
    /// The values many items share that the walk has clamped, by the address of the
    /// value: the value itself, and what clamping made of it. Holding the value keeps
    /// the items that still share it from looking like its only holders, which
    /// `Arc::get_mut` would let clamp it again in place, and keeps another value from
    /// taking its address during the walk.
    shared: HashMap<usize, Box<dyn Any>>,
}

impl Clamper {
    /// Steps into a field of the value being clamped.
    pub(crate) fn enter(&mut self, field: &'static str) {
        self.location.push(Step::Field(field));
    }

    /// Steps into an entry of the list being clamped.
    pub(crate) fn enter_index(&mut self, index: usize) {
        self.location.push(Step::Index(index));
    }

    /// Steps back out of the field last entered.
    pub(crate) fn leave(&mut self) {
        self.location.pop();
    }

    /// Clamps a field.
    pub(crate) fn visit<T: Clamp + ?Sized>(&mut self, field: &'static str, value: &mut T) {
        self.enter(field);
        value.clamp(self);
        self.leave();
    }

    /// Steps into a table, unless that nests tables deeper than [`MAX_TABLE_DEPTH`]:
    /// then it returns false and the walk leaves the table alone, which `validate`
    /// rejects.
    pub(crate) fn enter_table(&mut self) -> bool {
        if self.table_depth >= MAX_TABLE_DEPTH {
            return false;
        }
        self.table_depth += 1;
        true
    }

    /// Steps back out of the table last entered.
    pub(crate) fn leave_table(&mut self) {
        self.table_depth = self.table_depth.saturating_sub(1);
    }

    /// Steps into a text box, unless the walk is in one already: then it returns false
    /// and the walk leaves the inner box alone, which `validate` rejects.
    pub(crate) fn enter_text_box(&mut self) -> bool {
        !std::mem::replace(&mut self.in_text_box, true)
    }

    /// Steps back out of the text box entered.
    pub(crate) fn leave_text_box(&mut self) {
        self.in_text_box = false;
    }

    /// Records that the value being clamped was changed.
    pub(crate) fn clamped(&mut self, message: String) {
        self.report
            .push(ReportKind::ValueClamped, self.location.clone(), message);
    }

    pub(crate) fn finish(self) -> LayoutReport {
        self.report
    }
}

impl Check for Pt {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        if self.0.is_finite() {
            Ok(())
        } else {
            Err(checker.error(format!("{} is not a finite length", self.0)))
        }
    }
}

impl Check for f64 {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        if self.is_finite() {
            Ok(())
        } else {
            Err(checker.error(format!("{self} is not a finite number")))
        }
    }
}

impl Clamp for f64 {
    fn clamp(&mut self, _: &mut Clamper) {}
}

impl Check for PageSize {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        checker.visit("width", &self.width())?;
        checker.visit("height", &self.height())
    }
}

impl<T: Check> Check for Option<T> {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        match self {
            Some(value) => value.check(checker),
            None => Ok(()),
        }
    }
}

impl<T: Check> Check for Vec<T> {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        for (index, value) in self.iter().enumerate() {
            checker.location.push(Step::Index(index));
            value.check(checker)?;
            checker.location.pop();
        }
        Ok(())
    }
}

impl<T: Clamp> Clamp for Option<T> {
    fn clamp(&mut self, clamper: &mut Clamper) {
        if let Some(value) = self {
            value.clamp(clamper);
        }
    }
}

impl<T: Clamp> Clamp for Vec<T> {
    fn clamp(&mut self, clamper: &mut Clamper) {
        for (index, value) in self.iter_mut().enumerate() {
            clamper.location.push(Step::Index(index));
            value.clamp(clamper);
            clamper.location.pop();
        }
    }
}

impl<T: Check> Check for Box<T> {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        T::check(self, checker)
    }
}

impl<T: Clamp> Clamp for Box<T> {
    fn clamp(&mut self, clamper: &mut Clamper) {
        T::clamp(self, clamper);
    }
}

impl<T: Check> Check for Arc<T> {
    fn check(&self, checker: &mut Checker<'_>) -> Result<()> {
        T::check(self, checker)
    }
}

/// A value many items share is clamped once, where the walk first meets it, and every
/// item that shares it takes the same result: it stays shared, and only the first item is
/// reported. The producer's copy is never changed. The result does not depend on where
/// the walk meets the value, which holds for values whose clamp rules use no context of
/// the walk, such as paragraph properties; a shared value whose rules do (the depth of
/// tables, for one) needs a memo by context too. A value that compares unequal to itself
/// (one holding NaN, which `validate` rejects) is copied even when nothing changes.
impl<T: Clamp + Clone + PartialEq + 'static> Clamp for Arc<T> {
    fn clamp(&mut self, clamper: &mut Clamper) {
        if let Some(value) = Arc::get_mut(self) {
            value.clamp(clamper);
            return;
        }
        let key = Arc::as_ptr(self).cast::<()>() as usize;
        if let Some((_, done)) = clamper
            .shared
            .get(&key)
            .and_then(|entry| entry.downcast_ref::<(Arc<T>, Arc<T>)>())
        {
            *self = Arc::clone(done);
            return;
        }
        let mut value = T::clone(self);
        value.clamp(clamper);
        let done = if value == **self {
            Arc::clone(self)
        } else {
            Arc::new(value)
        };
        let original = std::mem::replace(self, Arc::clone(&done));
        clamper.shared.insert(key, Box::new((original, done)));
    }
}

impl Clamp for Pt {
    fn clamp(&mut self, _: &mut Clamper) {}
}

impl Clamp for PageSize {
    fn clamp(&mut self, _: &mut Clamper) {}
}

no_rules!(bool, u8, u16, u32, char, String, Color);
no_rules!(Arc<str>);

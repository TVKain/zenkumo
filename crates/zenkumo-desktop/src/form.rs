//! When a form's fields show their problems (#247): nothing while a field
//! is first being typed into; once it is left, or once the form is
//! submitted, it is checked as it changes, so its problem shows and
//! clears as it is typed. What the Instance refused stays until its field
//! changes.

/// The state of one form's checks. `F` names its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checks<F> {
    left: Vec<F>,
    submitted: bool,
    /// What the Instance refused: about one field, or the whole form.
    refused: Option<(Option<F>, String)>,
}

impl<F> Default for Checks<F> {
    fn default() -> Self {
        Checks {
            left: Vec::new(),
            submitted: false,
            refused: None,
        }
    }
}

impl<F: Copy + PartialEq> Checks<F> {
    /// `field` was left: it is checked from now on.
    pub fn left(&mut self, field: F) {
        if !self.left.contains(&field) {
            self.left.push(field);
        }
    }

    /// `field` was typed into: what the Instance said about it no longer
    /// holds.
    pub fn changed(&mut self, field: F) {
        if matches!(&self.refused, Some((Some(f), _)) if *f == field) {
            self.refused = None;
        }
    }

    /// The form was submitted: every field is checked from now on, and the
    /// last refusal is dropped.
    pub fn submitted(&mut self) {
        self.submitted = true;
        self.refused = None;
    }

    /// The Instance refused the form, because of `field` or, without one,
    /// for the whole form.
    pub fn refused(&mut self, field: Option<F>, message: impl Into<String>) {
        self.refused = Some((field, message.into()));
    }

    /// The problem to show under `field`: what the Instance refused about
    /// it, or else, once it is checked, what `check` finds.
    pub fn error_on(&self, field: F, check: impl FnOnce() -> Option<String>) -> Option<String> {
        if let Some((Some(f), message)) = &self.refused
            && *f == field
        {
            return Some(message.clone());
        }
        if self.submitted || self.left.contains(&field) {
            check()
        } else {
            None
        }
    }

    /// What the Instance refused about no one field, to show by the
    /// form's button.
    #[must_use]
    pub fn whole(&self) -> Option<&str> {
        match &self.refused {
            Some((None, message)) => Some(message),
            _ => None,
        }
    }
}

/// The first of `fields`, in order, that `check` finds wrong, with why.
pub fn first_wrong<F: Copy>(
    fields: &[F],
    check: impl Fn(F) -> Option<String>,
) -> Option<(F, String)> {
    fields.iter().find_map(|&f| check(f).map(|why| (f, why)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum F {
        A,
        B,
    }

    #[allow(clippy::unnecessary_wraps, reason = "a check's shape")]
    fn wrong() -> Option<String> {
        Some("wrong".into())
    }

    #[test]
    fn nothing_shows_while_a_field_is_first_typed_into() {
        let checks = Checks::<F>::default();
        assert_eq!(checks.error_on(F::A, wrong), None);
    }

    #[test]
    fn a_field_left_is_checked_and_the_others_are_not() {
        let mut checks = Checks::default();
        checks.left(F::A);
        assert_eq!(checks.error_on(F::A, wrong), wrong());
        assert_eq!(checks.error_on(F::B, wrong), None);
        assert_eq!(checks.error_on(F::A, || None), None, "fixed, it clears");
    }

    #[test]
    fn submitting_checks_every_field() {
        let mut checks = Checks::default();
        checks.submitted();
        assert_eq!(checks.error_on(F::B, wrong), wrong());
    }

    #[test]
    fn a_refusal_shows_under_its_field_until_that_field_changes() {
        let mut checks = Checks::default();
        checks.refused(Some(F::A), "taken");
        assert_eq!(checks.error_on(F::A, || None), Some("taken".into()));
        checks.changed(F::B);
        assert_eq!(checks.error_on(F::A, || None), Some("taken".into()));
        checks.changed(F::A);
        assert_eq!(checks.error_on(F::A, || None), None);
    }

    #[test]
    fn a_refusal_of_the_whole_form_is_apart_from_the_fields() {
        let mut checks = Checks::<F>::default();
        checks.refused(None, "can't be reached");
        assert_eq!(checks.whole(), Some("can't be reached"));
        assert_eq!(checks.error_on(F::A, || None), None);
        checks.submitted();
        assert_eq!(checks.whole(), None);
    }

    #[test]
    fn the_first_wrong_field_is_found_in_order() {
        let found = first_wrong(&[F::A, F::B], |f| (f == F::B).then(|| "no".to_owned()));
        assert_eq!(found, Some((F::B, "no".to_owned())));
    }
}

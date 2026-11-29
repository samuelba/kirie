//! Undo history: each step keeps a whole document, cheap because versions share their marks.

use crate::document::{Document, Op};

/// Undo and redo over whole documents.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    current: Document,
    past: Vec<Document>,
    future: Vec<Document>,
    /// The last step was made gradually and nothing has happened since, so it can still grow.
    gradual: bool,
}

impl History {
    /// How many steps back undo can go.
    const LIMIT: usize = 200;

    pub fn new(document: Document) -> Self {
        Self {
            current: document,
            past: Vec::new(),
            future: Vec::new(),
            gradual: false,
        }
    }

    pub fn current(&self) -> &Document {
        &self.current
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    /// Applies an edit as one undo step. Edits that change nothing leave no step; returns
    /// whether this one did.
    pub fn apply(&mut self, op: Op) -> bool {
        self.gradual = false;
        let next = self.current.apply(op);
        if next == self.current {
            return false;
        }
        self.past.push(std::mem::replace(&mut self.current, next));
        if self.past.len() > Self::LIMIT {
            self.past.remove(0);
        }
        self.future.clear();
        true
    }

    /// Applies one move of an edit made in many, like dragging a slider, so they all undo in
    /// one step. A move `continuing` the same drag joins the step the drag began, unless
    /// something else happened since, such as an undo; then it begins a step of its own. A drag
    /// back to where it began leaves no step, and its next move begins one anew.
    pub fn apply_gradually(&mut self, op: Op, continuing: bool) {
        if continuing && self.gradual {
            self.current = self.current.apply(op);
            if self.past.last() == Some(&self.current) {
                self.past.pop();
                self.gradual = false;
            }
        } else {
            self.gradual = self.apply(op);
        }
    }

    pub fn undo(&mut self) -> bool {
        self.gradual = false;
        let Some(previous) = self.past.pop() else {
            return false;
        };
        self.future
            .push(std::mem::replace(&mut self.current, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        self.gradual = false;
        let Some(next) = self.future.pop() else {
            return false;
        };
        self.past.push(std::mem::replace(&mut self.current, next));
        true
    }
}

#[cfg(test)]
mod tests {
    use kurbo::Point;

    use super::*;
    use crate::shape::{Kind, Paint, ShapeId};

    fn line(x: f64) -> Op {
        Op::Add {
            kind: Kind::Line {
                from: Point::new(x, 0.0),
                to: Point::new(x, 10.0),
            },
            paint: Paint::default(),
        }
    }

    #[test]
    fn history_undoes_and_redoes() {
        let mut history = History::new(Document::new(10, 10, 1.0));
        assert!(!history.can_undo());
        assert!(!history.undo());
        history.apply(line(1.0));
        history.apply(line(2.0));
        assert_eq!(history.current().shapes().len(), 2);
        assert!(history.undo());
        assert_eq!(history.current().shapes().len(), 1);
        assert!(history.can_redo());
        assert!(history.redo());
        assert_eq!(history.current().shapes().len(), 2);
        assert!(!history.redo());
        history.undo();
        history.apply(line(3.0));
        assert!(!history.can_redo());
    }

    #[test]
    fn edits_that_change_nothing_leave_no_step() {
        let mut history = History::new(Document::new(10, 10, 1.0));
        history.apply(Op::Clear);
        history.apply(Op::Remove {
            ids: vec![ShapeId(9)],
        });
        assert!(!history.can_undo());
    }

    #[test]
    fn a_drag_undoes_in_one_step() {
        let mut history = History::new(Document::new(10, 10, 1.0));
        history.apply(line(1.0));
        history.apply_gradually(line(2.0), false);
        history.apply_gradually(line(3.0), true);
        history.apply_gradually(line(4.0), true);
        assert_eq!(history.current().shapes().len(), 4);
        history.undo();
        assert_eq!(history.current().shapes().len(), 1);
        assert!(!History::new(Document::new(1, 1, 1.0)).apply(Op::Clear));
    }

    #[test]
    fn a_drag_back_to_where_it_began_leaves_no_step() {
        let start = Document::SPOTLIGHT_BRIGHTNESS;
        let dragged = |moves: &[f64]| {
            let mut history = History::new(Document::new(10, 10, 1.0));
            history.apply(line(1.0));
            for (index, by) in moves.iter().enumerate() {
                history.apply_gradually(Op::SetSpotlightBrightness(start + by), index > 0);
            }
            history.undo();
            history
        };
        let back = dragged(&[0.2, 0.0]);
        assert_eq!(
            back.current().shapes().len(),
            0,
            "the undo takes back the line"
        );
        let on = dragged(&[0.2, 0.0, 0.3]);
        assert_eq!(on.current().spotlight_brightness, start);
        assert_eq!(
            on.current().shapes().len(),
            1,
            "a drag that moves on after coming back undoes in one step"
        );
    }

    #[test]
    fn a_drag_never_joins_a_step_it_did_not_begin() {
        let mut history = History::new(Document::new(10, 10, 1.0));
        history.apply(line(1.0));
        history.apply_gradually(line(2.0), false);
        history.undo();
        history.apply_gradually(line(3.0), true);
        assert!(
            history.undo(),
            "the move after the undo is a step of its own"
        );
        assert_eq!(
            history.current().shapes().len(),
            1,
            "the first line is kept"
        );
        history.apply_gradually(line(5.0), false);
        history.apply(line(6.0));
        history.apply_gradually(line(7.0), true);
        history.undo();
        assert_eq!(history.current().shapes().len(), 3);
    }

    #[test]
    fn history_is_bounded() {
        let mut history = History::new(Document::new(10, 10, 1.0));
        for x in 0..(History::LIMIT + 10) {
            #[allow(clippy::cast_precision_loss)]
            history.apply(line(x as f64));
        }
        let mut steps = 0;
        while history.undo() {
            steps += 1;
        }
        assert_eq!(steps, History::LIMIT);
    }
}

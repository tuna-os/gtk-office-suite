//! The only place that knows how a long list is drawn.
//!
//! A list is a number of rows and a function that draws one of them, which is
//! all a virtualised list needs. When rune-adwaita has one, it replaces the
//! body of `build` here and nothing else changes. Until then every row is
//! built on every frame, which is fine for the pages of messages loaded so far.

use adw::{Build, prelude::*, rune};

type DrawRow<A> = Box<dyn Fn(usize, &mut Build<'_, A>) -> rune::El>;

/// A column of `count` rows.
pub struct LongList<A> {
    count: usize,
    row: DrawRow<A>,
}

impl<A: App> LongList<A> {
    pub fn new(count: usize, row: impl Fn(usize, &mut Build<'_, A>) -> rune::El + 'static) -> Self {
        Self {
            count,
            row: Box::new(row),
        }
    }
}

impl<A: App> Widget<A> for LongList<A> {
    fn build(self: Box<Self>, b: &mut Build<'_, A>) -> rune::El {
        let list = rune::col().w_full().role("list");
        (0..self.count).fold(list, |list, i| list.child((self.row)(i, b)))
    }
}

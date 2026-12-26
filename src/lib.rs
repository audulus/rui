//! Build reactive user interfaces by composing [views](View).
//!
//! A view describes what to display. For example, [`vstack`] arranges its
//! children vertically, while [`hstack`] places them side by side.
//! Use [`state`] to keep a value across rebuilds of a view.
//!
//! # A counter
//!
//! `state` takes an initializer and a function that builds the view.
//! The second function receives a handle to the value and a shared
//! [`Context`]. Index the context with the handle to read the current count.
//! A [`button`] action receives a mutable context, so it can update the
//! same value when clicked.
//!
//! ```no_run
//! # #[cfg(feature = "winit")]
//! # {
//! use rui::*;
//!
//! state(
//!     || 0,
//!     |count, cx| {
//!         vstack((
//!             cx[count].padding(Auto),
//!             button("Increment", move |cx| {
//!                 cx[count] += 1;
//!             }),
//!         ))
//!     },
//! )
//! .run();
//! # }
//! ```
//!
//! The default `winit` feature provides the `.run()` method, which opens a
//! window and starts the event loop. See [`state`] for more on how rui
//! tracks which views depend on a value.

// #![feature(type_alias_impl_trait)]

pub use vger;
use vger::color::*;
pub use vger::{LineMetrics, PaintIndex, Vger};

mod view;
pub use view::*;

mod viewid;
pub use viewid::*;

mod viewtuple;
pub use viewtuple::*;

mod event;
pub use event::*;

mod lens;
pub use lens::*;

mod binding;
pub use binding::*;

mod context;
pub use context::*;

mod node;
pub(crate) use node::*;

mod views;
pub use views::*;

mod paint;
pub use paint::*;

mod modifiers;
pub use modifiers::*;

mod colors;
pub use colors::*;

mod align;
pub use align::*;

mod region;
pub use region::*;

mod timing;

#[cfg(feature = "winit")]
mod winit_event_loop;

#[cfg(feature = "winit")]
pub use winit_event_loop::*;

// See https://rust-lang.github.io/api-guidelines/future-proofing.html
pub(crate) mod private {
    pub trait Sealed {}
}

#[cfg(test)]
mod node_tests;

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod screenshot_tests;

#[cfg(test)]
mod test_harness;

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn test_button() {
        let _ = button(text("click me"), |_cx| {
            println!("clicked!");
        });
    }
}

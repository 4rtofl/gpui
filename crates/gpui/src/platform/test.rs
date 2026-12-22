// Changed by 4rtofl from gpui 0.3.0 (Apache-2.0): see FORK.md.
mod dispatcher;
mod display;
mod platform;
mod window;

cfg_select! {
    any(test, feature = "test-support") => {
        pub use dispatcher::TestDispatcher;
    }
    _ => {
        pub(crate) use dispatcher::TestDispatcher;
    }
}
pub(crate) use display::*;
pub(crate) use platform::*;
pub(crate) use window::*;

#[cfg(any(test, feature = "test-support"))]
pub use platform::{TestScreenCaptureSource, TestScreenCaptureStream};

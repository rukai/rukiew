//! Formats a [`Review`] in the textual format used by the CLI and the test cases.
//!
//! See the readme's "Test cases" section for a description of the format.

use crate::Review;

/// Render a review as text, in exactly the format of a test case's `output.txt`.
pub fn render(review: &Review) -> String {
    let _ = review;
    todo!("text::render")
}

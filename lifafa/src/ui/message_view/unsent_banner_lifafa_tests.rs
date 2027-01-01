//! Fork-only: the banner of an Outbox message whose send may have gone out.

use super::unsent_row_html;
use crate::models::SEND_UNCERTAIN_MARK;

#[test]
fn an_uncertain_send_is_not_called_unsent() {
    let html = unsent_row_html(&format!("{SEND_UNCERTAIN_MARK}It may have been sent."));
    assert!(html.contains("It may have been sent."), "{html}");
    assert!(!html.contains(SEND_UNCERTAIN_MARK), "{html}");
    assert!(!html.contains("Not sent"), "{html}");
}

#[test]
fn a_failed_send_still_says_so() {
    let html = unsent_row_html("550 <no such user>");
    assert!(
        html.contains("<b>Not sent:</b> 550 &lt;no such user&gt;"),
        "{html}"
    );
}

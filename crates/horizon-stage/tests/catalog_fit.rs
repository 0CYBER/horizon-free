#[expect(dead_code, reason = "tests skip the example CLI")]
#[path = "../examples/catalog_fit.rs"]
mod worker;

use mod_surface::uses::{Change, Fit, Misfit};
use worker::diagnosis;

#[test]
fn large_diagnoses_preserve_counts_and_bound_each_message() {
    let changes = (0..1000)
        .map(|i| Misfit {
            id: format!("hook:{i}{}", "é".repeat(4096)),
            change: Change::Removed,
        })
        .collect();
    let result = diagnosis(Fit::DoesNotFit(changes));
    assert_eq!(result["change_count"], 1000);
    assert!(result["reason"].as_str().unwrap().contains("hook"));
    assert_eq!(result["changes"].as_array().unwrap().len(), 4);
    assert!(result.to_string().len() < 4096);
}

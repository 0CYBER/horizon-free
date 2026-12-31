//! Graphics device recovery retry unit tests.

use super::{DEVICE_RECOVERY_RETRY_DELAYS, alternate_after_loss, recover_renderer_with_retry};
use horizon_client::graphics::GraphicsApi;
use std::time::{Duration, Instant};

#[test]
fn linux_auto_tries_opengl_once_after_losing_vulkan_again() {
    use GraphicsApi::{OpenGl, Vulkan};
    let start = Instant::now();
    let again = start + Duration::from_secs(3);
    let (mut last, mut retried) = (None, None);
    let mut lose =
        |at, api| alternate_after_loss(&mut last, &mut retried, at, Some(api), true, "linux");
    assert_eq!(lose(start, Vulkan).unwrap(), None);
    assert_eq!(lose(again, Vulkan).unwrap(), Some(OpenGl));
    assert!(lose(again, OpenGl).is_err());
    assert_eq!(lose(again + Duration::from_secs(60), Vulkan).unwrap(), None);

    for (first, auto, os) in [
        (Some(Vulkan), false, "linux"),
        (Some(Vulkan), true, "windows"),
        (Some(OpenGl), true, "linux"),
        (None, true, "linux"),
    ] {
        let (mut last, mut retried) = (None, None);
        let mut lose = |at, api| alternate_after_loss(&mut last, &mut retried, at, api, auto, os);
        lose(start, first).unwrap();
        assert!(lose(again, Some(Vulkan)).is_err());
    }
}

#[test]
fn preferred_backend_succeeds_on_retry_without_fallback() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result = recover_renderer_with_retry(
        Some(GraphicsApi::Vulkan),
        GraphicsApi::Auto,
        &DEVICE_RECOVERY_RETRY_DELAYS,
        |d| sleeps.push(d),
        |&(api, _)| Some(api),
        |api| {
            calls.push(api);
            if calls.len() < 3 {
                Err("driver resetting")
            } else {
                Ok((GraphicsApi::Vulkan, "vulkan-recovered"))
            }
        },
    );
    assert_eq!(result, Ok((GraphicsApi::Vulkan, "vulkan-recovered")));
    assert_eq!(
        calls,
        vec![
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan
        ]
    );
    assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS[..2]);
}

#[test]
fn preferred_backend_retries_when_search_returns_another_backend() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result = recover_renderer_with_retry(
        Some(GraphicsApi::Vulkan),
        GraphicsApi::Auto,
        &DEVICE_RECOVERY_RETRY_DELAYS,
        |d| sleeps.push(d),
        |&(api, _)| Some(api),
        |api| -> Result<(GraphicsApi, &'static str), &'static str> {
            calls.push(api);
            if calls.len() < 3 {
                Ok((GraphicsApi::OpenGl, "premature-gl"))
            } else {
                Ok((GraphicsApi::Vulkan, "vulkan-recovered"))
            }
        },
    );
    assert_eq!(result, Ok((GraphicsApi::Vulkan, "vulkan-recovered")));
    assert_eq!(
        calls,
        vec![
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan
        ]
    );
    assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS[..2]);
}

#[test]
fn preferred_backend_exhausts_retries_then_falls_back_once() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result = recover_renderer_with_retry(
        Some(GraphicsApi::Vulkan),
        GraphicsApi::Auto,
        &DEVICE_RECOVERY_RETRY_DELAYS,
        |d| sleeps.push(d),
        |&(api, _)| Some(api),
        |api| {
            calls.push(api);
            if api == GraphicsApi::Auto {
                Ok((GraphicsApi::OpenGl, "auto-fallback"))
            } else {
                Err("vulkan still gone")
            }
        },
    );
    assert_eq!(result, Ok((GraphicsApi::OpenGl, "auto-fallback")));
    assert_eq!(
        calls,
        vec![
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Vulkan,
            GraphicsApi::Auto,
        ]
    );
    assert_eq!(sleeps, DEVICE_RECOVERY_RETRY_DELAYS);
}

#[test]
fn preferred_matching_fallback_makes_no_extra_call() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result: Result<(GraphicsApi, &'static str), &'static str> = recover_renderer_with_retry(
        Some(GraphicsApi::Dx12),
        GraphicsApi::Dx12,
        &[Duration::from_millis(10), Duration::from_millis(20)],
        |d| sleeps.push(d),
        |&(api, _)| Some(api),
        |api| {
            calls.push(api);
            Err("dx12 failed")
        },
    );
    assert_eq!(result, Err("dx12 failed"));
    assert_eq!(
        calls,
        vec![GraphicsApi::Dx12, GraphicsApi::Dx12, GraphicsApi::Dx12]
    );
    assert_eq!(
        sleeps,
        vec![Duration::from_millis(10), Duration::from_millis(20)]
    );
}

#[test]
fn missing_preferred_retries_fallback_with_backoff() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result = recover_renderer_with_retry(
        None,
        GraphicsApi::Auto,
        &[Duration::from_millis(10), Duration::from_millis(20)],
        |d| sleeps.push(d),
        |&(api, _)| Some(api),
        |api| {
            calls.push(api);
            if calls.len() == 2 {
                Ok((GraphicsApi::Vulkan, "recovered"))
            } else {
                Err("not yet")
            }
        },
    );
    assert_eq!(result, Ok((GraphicsApi::Vulkan, "recovered")));
    assert_eq!(calls, vec![GraphicsApi::Auto, GraphicsApi::Auto]);
    assert_eq!(sleeps, vec![Duration::from_millis(10)]);
}

#[test]
fn software_adapter_actual_api_none_does_not_short_circuit_preferred_gpu_retries() {
    let mut calls = Vec::new();
    let mut sleeps = Vec::new();
    let result = recover_renderer_with_retry(
        Some(GraphicsApi::Dx12),
        GraphicsApi::Auto,
        &[Duration::from_millis(10), Duration::from_millis(20)],
        |d| sleeps.push(d),
        |&(actual, _)| actual,
        |api| {
            calls.push(api);
            if api == GraphicsApi::Dx12 && calls.len() == 1 {
                // Software adapter (e.g. WARP on Dx12) reports None from graphics_api().
                Ok((None, "warp"))
            } else if api == GraphicsApi::Dx12 && calls.len() == 2 {
                Ok((Some(GraphicsApi::Dx12), "dx12-gpu"))
            } else {
                Err("failed")
            }
        },
    );
    assert_eq!(result, Ok((Some(GraphicsApi::Dx12), "dx12-gpu")));
    assert_eq!(calls, vec![GraphicsApi::Dx12, GraphicsApi::Dx12]);
    assert_eq!(sleeps, vec![Duration::from_millis(10)]);
}

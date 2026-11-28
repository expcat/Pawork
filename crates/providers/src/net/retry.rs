//! 重试与错误归一化（P2-10）。
//!
//! 把各 Provider 五花八门的 HTTP / 网络错误归一为 [`ProviderError`]，并判定是否
//! 可重试、建议的重试等待时间，以及退避策略。

use std::time::Duration;

use pawork_domain::{ProviderError, ProviderErrorKind};

/// 归一化 HTTP 响应状态码为 [`ProviderError`]。
///
/// `retry_after` 为响应头 `Retry-After` 的原始值（由调用方提取）。
/// 响应正文不读取、不写入 `message`（上游正文可能回显 token）。
pub fn classify_status(status: reqwest::StatusCode, retry_after: Option<&str>) -> ProviderError {
    let kind = match status.as_u16() {
        401 => ProviderErrorKind::Authentication,
        403 => ProviderErrorKind::Authorization,
        404 => ProviderErrorKind::ModelNotFound,
        408 => ProviderErrorKind::Timeout,
        413 => ProviderErrorKind::ContextTooLarge,
        429 => ProviderErrorKind::RateLimited,
        400 => ProviderErrorKind::InvalidRequest,
        451 => ProviderErrorKind::ContentFiltered,
        402 => ProviderErrorKind::QuotaExceeded,
        500 | 502 | 503 | 504 => ProviderErrorKind::ProviderUnavailable,
        _ if status.is_client_error() => ProviderErrorKind::InvalidRequest,
        _ if status.is_server_error() => ProviderErrorKind::ProviderUnavailable,
        _ => ProviderErrorKind::Unknown,
    };

    let mut error = ProviderError::new(kind, format!("HTTP {}", status.as_u16()));
    error.http_status = Some(status.as_u16());

    // 只保留能用毫秒表示的 Retry-After。
    if error.retryable {
        error.retry_after_ms = retry_after
            .and_then(parse_retry_after)
            .and_then(|duration| u64::try_from(duration.as_millis()).ok());
    }

    error
}

/// 归一化请求阶段（连接 / 发送 / 超时）的错误。
pub fn classify_request_error(error: reqwest::Error) -> ProviderError {
    let message = redact_request_error(&error);
    if error.is_timeout() {
        ProviderError::new(ProviderErrorKind::Timeout, message)
    } else if error.is_connect() {
        ProviderError::new(ProviderErrorKind::Network, message)
    } else if error.is_body() || error.is_decode() {
        // 响应体读取 / 解码失败视作流中断
        ProviderError::new(ProviderErrorKind::StreamInterrupted, message)
    } else if error.is_request() {
        ProviderError::new(ProviderErrorKind::InvalidRequest, message)
    } else {
        ProviderError::new(ProviderErrorKind::Network, message)
    }
}

fn redact_request_error(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_body() {
        "body"
    } else if error.is_decode() {
        "decode"
    } else if error.is_request() {
        "request"
    } else {
        "network"
    };
    match error.url() {
        Some(url) => format!("http {kind} error from {}", super::redact_url_origin(url)),
        None => format!("http {kind} error"),
    }
}

/// 解析 HTTP `Retry-After` 头。支持：
/// - 整数秒（`"120"`）；
/// - IMF-fixdate（如 `"Wed, 21 Oct 2015 07:28:00 GMT"`）。
///
/// 解析失败返回 `None`，绝不 panic。
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();

    // 整数秒
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse().ok().map(Duration::from_secs);
    }

    parse_http_date(value)
}

/// 最小化的 HTTP-date 解析器：仅识别 `Wed, 21 Oct 2015 07:28:00 GMT` 这类
/// IMF-fixdate。相对当前时间计算等待时长（已过期为 0 等待，但仍返回 Some(0)）。
fn parse_http_date(value: &str) -> Option<Duration> {
    let mut parts = value.split(' ');
    let weekday = parts.next()?;
    let day = parse_date_digits(parts.next()?, 2)?;
    let month = month_index(parts.next()?)?;
    let year = parse_date_digits(parts.next()?, 4)?;
    let (h, m, s) = parse_hms(parts.next()?)?;
    if parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }

    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }

    let days = civil_to_days(year, month, day);
    // Unix epoch 为周四。
    if weekday
        != ["Thu,", "Fri,", "Sat,", "Sun,", "Mon,", "Tue,", "Wed,"][days.rem_euclid(7) as usize]
    {
        return None;
    }
    let epoch_seconds = days * 86_400 + h * 3_600 + m * 60 + s;
    let delta = epoch_seconds.saturating_sub(current_unix_seconds()).max(0);
    Some(Duration::from_secs(delta as u64))
}

fn parse_date_digits(value: &str, width: usize) -> Option<i64> {
    if value.len() != width || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn month_index(s: &str) -> Option<i64> {
    match s {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

fn parse_hms(time: &str) -> Option<(i64, i64, i64)> {
    let mut it = time.split(':');
    let h = parse_date_digits(it.next()?, 2)?;
    let m = parse_date_digits(it.next()?, 2)?;
    let s = parse_date_digits(it.next()?, 2)?;
    (h <= 23 && m <= 59 && s <= 60 && it.next().is_none()).then_some((h, m, s))
}

/// Howard Hinnant 的民用日期 → 自 epoch 起的天数算法（返回 UTC 天数）。
fn civil_to_days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let month = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * month + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// 获取当前 Unix 时间戳（秒）。优先用 std，跨平台一致。
fn current_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_status_codes() {
        let auth = classify_status(reqwest::StatusCode::UNAUTHORIZED, None);
        assert_eq!(auth.kind, ProviderErrorKind::Authentication);
        assert_eq!(auth.message, "HTTP 401");
        assert!(!auth.retryable);
        assert!(!auth.message.contains("bad key"));

        let rl = classify_status(reqwest::StatusCode::TOO_MANY_REQUESTS, Some("5"));
        assert_eq!(rl.kind, ProviderErrorKind::RateLimited);
        assert_eq!(rl.message, "HTTP 429");
        assert!(rl.retryable);
        assert_eq!(rl.retry_after_ms, Some(5_000));

        let overflow = classify_status(reqwest::StatusCode::PAYLOAD_TOO_LARGE, None);
        assert_eq!(overflow.kind, ProviderErrorKind::ContextTooLarge);
        assert_eq!(overflow.message, "HTTP 413");
        assert!(!overflow.retryable);

        let server = classify_status(reqwest::StatusCode::BAD_GATEWAY, None);
        assert_eq!(server.kind, ProviderErrorKind::ProviderUnavailable);
        assert_eq!(server.message, "HTTP 502");
        assert!(server.retryable);
    }

    #[test]
    fn classify_status_401_drops_body_plaintext_token() {
        const TOKEN: &str = "sk-leak-token-401-body";
        let error = classify_status(reqwest::StatusCode::UNAUTHORIZED, None);
        assert_eq!(error.kind, ProviderErrorKind::Authentication);
        assert_eq!(error.message, "HTTP 401");
        assert!(!error.message.contains(TOKEN));
        assert_eq!(error.http_status, Some(401));
    }

    #[test]
    fn parse_retry_after_seconds_and_date() {
        assert_eq!(parse_retry_after("120"), Some(Duration::from_secs(120)));
        assert_eq!(parse_retry_after("  3  "), Some(Duration::from_secs(3)));

        // 过期的 HTTP-date 应解析为 0 等待（仍返回 Some）
        let past = parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(past, Some(Duration::ZERO));

        assert_eq!(
            parse_retry_after("Tue, 29 Feb 2000 23:59:59 GMT"),
            Some(Duration::ZERO)
        );
        for value in [
            "not-a-date",
            "+5",
            "Mon, 00 Mar 2026 00:00:00 GMT",
            "Mon, 29 Feb 2100 00:00:00 GMT",
            "Mon, 31 Apr 2026 00:00:00 GMT",
            "Sun, 01 Mar 2026 24:00:00 GMT",
            "Sun, 01 Mar 2026 00:00:00 GMT extra",
            "Mon, 01 Mar 2026 00:00:00 GMT",
        ] {
            assert_eq!(parse_retry_after(value), None, "{value}");
        }
    }

    #[test]
    fn non_retryable_kinds_ignore_retry_after() {
        // 401 不可重试，即使带 Retry-After 也不采纳
        let err = classify_status(reqwest::StatusCode::UNAUTHORIZED, Some("10"));
        assert_eq!(err.retry_after_ms, None);
    }

    #[test]
    fn classify_request_error_redacts_url_userinfo_path_and_query() {
        const SECRET: &str = "s3cret-token-pass";
        let raw = format!("https://alice:{SECRET}@oauth.example/v1/token?code=leak");
        let error = reqwest_error_with_url(&raw);
        assert!(
            error.to_string().contains(SECRET) || error.url().is_some(),
            "precondition: reqwest error should carry the URL"
        );
        let classified = classify_request_error(error);
        assert!(
            !classified.message.contains(SECRET),
            "{}",
            classified.message
        );
        assert!(
            !classified.message.contains("alice"),
            "{}",
            classified.message
        );
        assert!(
            !classified.message.contains("/v1/token"),
            "{}",
            classified.message
        );
        assert!(
            !classified.message.contains("code=leak"),
            "{}",
            classified.message
        );
        assert!(
            classified.message.contains("https://oauth.example"),
            "{}",
            classified.message
        );
    }

    fn reqwest_error_with_url(url: &str) -> reqwest::Error {
        let parsed: reqwest::Url = url.parse().expect("url");
        reqwest::Client::builder()
            .user_agent("\0")
            .build()
            .expect_err("invalid user-agent")
            .with_url(parsed)
    }
}

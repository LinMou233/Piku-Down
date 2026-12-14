use regex::Regex;
use std::sync::LazyLock;
use url::Url;

static X_STATUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/(?:[^/]+/status|i/web/status)/([0-9]+)(?:/video/[0-9]+)?/?$").unwrap()
});
static BILI_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)(?:^|/)(BV[0-9A-Za-z]{10}|av[0-9]+)(?:$|[/?#\s])").unwrap()
});
static DEVICE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)").unwrap());

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Clone, Debug)]
pub struct Source {
    pub platform: String,
    pub url: String,
    pub key: String,
}
pub fn source(input: &str) -> Result<Source, String> {
    let input = input.trim();
    if input.len() > 8192 {
        return Err("链接过长".into());
    }
    if let Ok(url) = Url::parse(input) {
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return Err("请使用完整的HTTPS视频链接".into());
        }
        let host = url.host_str().unwrap_or_default();
        if [
            "x.com",
            "www.x.com",
            "mobile.x.com",
            "twitter.com",
            "www.twitter.com",
            "mobile.twitter.com",
        ]
        .contains(&host)
        {
            let id = X_STATUS
                .captures(url.path())
                .and_then(|x| x.get(1))
                .ok_or("请粘贴X帖子的链接")?;
            let normalized = format!("https://x.com/i/web/status/{}", id.as_str());
            return Ok(Source {
                platform: "x".into(),
                key: normalized.clone(),
                url: normalized,
            });
        }
        if [
            "youtube.com",
            "www.youtube.com",
            "m.youtube.com",
            "music.youtube.com",
            "youtu.be",
            "www.youtu.be",
        ]
        .contains(&host)
        {
            let id = if host.ends_with("youtu.be") {
                url.path().trim_matches('/').into()
            } else if url.path() == "/watch" {
                url.query_pairs()
                    .find(|(k, _)| k == "v")
                    .map(|(_, v)| v)
                    .unwrap_or_default()
            } else {
                let mut parts = url.path().trim_start_matches('/').split('/');
                match (parts.next(), parts.next()) {
                    (Some("shorts" | "embed" | "live"), Some(id)) => id.into(),
                    _ => return Err("请粘贴单个YouTube视频或Shorts链接".into()),
                }
            };
            if id.len() != 11 || !valid_id(&id) {
                return Err("请粘贴单个YouTube视频或Shorts链接".into());
            }
            let normalized = format!("https://www.youtube.com/watch?v={id}");
            return Ok(Source {
                platform: "youtube".into(),
                key: normalized.clone(),
                url: normalized,
            });
        }
        if host == "b23.tv" {
            let slug = url.path().strip_prefix('/').unwrap_or_default();
            if !valid_id(slug.strip_suffix('/').unwrap_or(slug)) {
                return Err("无效的b23.tv短链接".into());
            }
            let normalized = format!("https://b23.tv{}", url.path().trim_end_matches('/'));
            return Ok(Source {
                platform: "bilibili".into(),
                key: normalized.clone(),
                url: normalized,
            });
        }
        if !["bilibili.com", "www.bilibili.com", "m.bilibili.com"].contains(&host) {
            return Err("不支持的视频链接".into());
        }
    }
    let id = BILI_ID
        .captures(input)
        .and_then(|c| c.get(1))
        .ok_or("请输入BV号、av号或支持的视频链接")?
        .as_str();
    let id = format!(
        "{}{}",
        if id[..2].eq_ignore_ascii_case("av") {
            "av"
        } else {
            "BV"
        },
        &id[2..]
    );
    Ok(Source {
        platform: "bilibili".into(),
        key: format!("bili:{id}"),
        url: id,
    })
}
/// b23.tv短链接可能跳往的B站地址：HTTP或HTTPS的b23.tv、bilibili.com（含子域名），不带账号或端口。
pub fn short_link_hop(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            let host = host.to_ascii_lowercase();
            host == "b23.tv" || host == "bilibili.com" || host.ends_with(".bilibili.com")
        })
}
/// 展开短链接时只在b23.tv内部跟随重定向；跳往bilibili.com等其他地址时停下，
/// 只读取Location，不请求目标页面（无Cookie的请求常被B站以412拒绝）。
pub fn short_link_follow(url: &Url) -> bool {
    short_link_hop(url)
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("b23.tv"))
}
/// 把短链接重定向的Location解析为B站地址，HTTP改为HTTPS后再交给source()；非B站地址返回None。
pub fn short_link_target(base: &Url, location: &str) -> Option<Url> {
    let mut url = base.join(location).ok()?;
    if !short_link_hop(&url) {
        return None;
    }
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    Some(url)
}
/// 文件名主体的最大长度（UTF-16单位）。
pub const NAME_UNITS: usize = 140;
pub fn safe_name(name: &str) -> String {
    let mut units = 0;
    let mut value: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= NAME_UNITS
        })
        .collect();
    value = value.trim_end_matches(['.', ' ']).into();
    if value.is_empty() {
        return "video".into();
    }
    if DEVICE_NAME.is_match(&value) {
        if units >= NAME_UNITS && value.encode_utf16().count() == NAME_UNITS {
            value.pop();
        }
        value.insert(0, '_');
    }
    value
}
pub fn fps(value: &serde_json::Value) -> f64 {
    if let Some(n) = value.as_f64() {
        return n.max(0.0);
    }
    let raw = value.as_str().unwrap_or_default();
    let (numerator, denominator) = raw.split_once('/').unwrap_or((raw, "1"));
    let a = numerator.parse::<f64>().unwrap_or_default();
    let b = denominator.parse::<f64>().unwrap_or_default();
    let result = a / b;
    if a > 0.0 && b > 0.0 && result.is_finite() {
        result
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_links_keep_canonical_ids() {
        assert_eq!(
            source("https://twitter.com/u/status/123/video/2?s=20")
                .unwrap()
                .key,
            source("https://x.com/i/web/status/123").unwrap().key
        );
        assert_eq!(
            source("https://youtu.be/jNQXAC9IVRw/").unwrap().key,
            source("https://youtube.com/shorts/jNQXAC9IVRw")
                .unwrap()
                .key
        );
        for raw in [
            "https://b23.tv/",
            "https://b23.tv/a/b",
            "https://youtu.be/too-short",
            "https://x.com/name/status/１２",
            "https://youtube.com/shorts/invalid!",
        ] {
            assert!(source(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn reserved_prefix_stays_inside_filename_budget() {
        let output = safe_name(&format!("con.{}", "🦀".repeat(68)));
        assert!(output.starts_with("_con."));
        assert!(output.encode_utf16().count() <= NAME_UNITS);
    }

    #[test]
    fn frame_rates_must_be_finite_and_positive() {
        let fps_of = |s| fps(&serde_json::Value::String(s));
        assert!((fps_of("60000/1001".into()) - 59.94).abs() < 0.001);
        for bad in ["-10", "60/0", "0/0", "5/1/3", "inf", "1e300/1e-300"] {
            assert_eq!(fps_of(bad.into()), 0.0);
        }
    }

    #[test]
    fn youtube_aliases_deduplicate() {
        assert_eq!(
            source("https://youtu.be/jNQXAC9IVRw?t=2").unwrap().key,
            source("https://www.youtube.com/watch?v=jNQXAC9IVRw&list=other")
                .unwrap()
                .key
        );
    }
    #[test]
    fn rejects_untrusted_links() {
        for s in [
            "https://x.com.evil.com/u/status/123",
            "https://user@x.com/u/status/123",
            "http://youtu.be/jNQXAC9IVRw",
            "file:///tmp/BV17x411w7KC",
        ] {
            assert!(source(s).is_err(), "{s}");
        }
    }
    #[test]
    fn bv_and_short_link() {
        assert_eq!(source("BV17x411w7KC").unwrap().key, "bili:BV17x411w7KC");
        assert_eq!(
            source("https://b23.tv/eOYc04u?foo=1").unwrap().url,
            "https://b23.tv/eOYc04u"
        );
    }
    #[test]
    fn short_links_only_follow_bilibili_hops() {
        for ok in [
            "https://b23.tv/eOYc04u",
            "https://www.bilibili.com/video/BV17x411w7KC?share_source=copy",
            "https://m.bilibili.com/video/BV17x411w7KC",
            "http://www.bilibili.com/video/BV17x411w7KC",
        ] {
            assert!(short_link_hop(&Url::parse(ok).unwrap()), "{ok}");
        }
        for bad in [
            "ftp://www.bilibili.com/video/BV17x411w7KC",
            "https://evil.test/BV17x411w7KC",
            "https://bilibili.com.evil.test/",
            "https://evilbilibili.com/",
            "https://user@www.bilibili.com/",
            "https://www.bilibili.com:8443/",
        ] {
            assert!(!short_link_hop(&Url::parse(bad).unwrap()), "{bad}");
        }
        // 只在b23.tv内部跟随，跳往B站页面时停下读取Location。
        assert!(short_link_follow(&Url::parse("http://b23.tv/abc").unwrap()));
        assert!(!short_link_follow(
            &Url::parse("https://www.bilibili.com/video/BV17x411w7KC").unwrap()
        ));
        let base = Url::parse("https://b23.tv/eOYc04u").unwrap();
        let target =
            short_link_target(&base, "http://www.bilibili.com/video/BV17x411w7KC?x=1").unwrap();
        assert_eq!(
            target.as_str(),
            "https://www.bilibili.com/video/BV17x411w7KC?x=1"
        );
        assert_eq!(source(target.as_str()).unwrap().key, "bili:BV17x411w7KC");
        assert!(short_link_target(&base, "https://evil.test/BV17x411w7KC").is_none());
        // 展开后仍停在b23.tv时，key不是bili:前缀，会被拒绝。
        assert!(!source("https://b23.tv/eOYc04u")
            .unwrap()
            .key
            .starts_with("bili:"));
    }
    #[test]
    fn filename_protects_reserved_paths() {
        assert_eq!(safe_name("con.txt"), "_con.txt");
        assert_eq!(safe_name("../a/b: "), ".._a_b_");
        assert_eq!(safe_name("..."), "video");
    }
    #[test]
    fn id_prefixes_are_normalized_without_changing_bv_payload() {
        assert_eq!(source("AV123").unwrap().url, "av123");
        assert_eq!(
            source("bv17x411w7KC").unwrap().key,
            source("BV17x411w7KC").unwrap().key
        );
    }
    #[test]
    fn emoji_filenames_fit_the_existing_utf16_length_limit() {
        let name = safe_name(&"🦀".repeat(100));
        assert_eq!(name.encode_utf16().count(), 140);
        assert_eq!(name.chars().count(), 70);
    }
}

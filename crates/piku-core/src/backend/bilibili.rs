use super::{account::BiliSession, text, Backend};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const CACHE_TTL: Duration = Duration::from_secs(60);
const CACHE_LIMIT: usize = 64;
pub(super) type PlayCache = std::collections::HashMap<String, (Instant, Arc<Value>)>;

fn cancelled_request(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("下载已取消".into())
    } else {
        Ok(())
    }
}

impl BiliSession {
    /// 请求B站接口，返回完整响应（含code与message），不检查业务状态码。
    pub(super) async fn api_body(
        &self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let request = self
            .client
            .get(url)
            .header("Referer", "https://www.bilibili.com/")
            .timeout(Duration::from_secs(15));
        let result = tokio::select! {
            r = request.send() => r.map_err(|_| "B站网络请求失败")?,
            _ = cancel.cancelled() => return Err("下载已取消".into()),
        };
        if !result.status().is_success() {
            return Err(format!("B站网络请求失败：{}", result.status().as_u16()));
        }
        let value = tokio::select! {
            r = result.json() => r.map_err(|_| "B站返回数据无效")?,
            _ = cancel.cancelled() => return Err("下载已取消".into()),
        };
        Ok(value)
    }
}

pub(super) fn api_data(mut value: Value) -> Result<Value, String> {
    if value["code"] != 0 {
        return Err(format!(
            "B站返回{}：{}",
            value["code"],
            text(&value, "message")
        ));
    }
    let key = if value.get("data").is_some() {
        "data"
    } else {
        "result"
    };
    Ok(value.get_mut(key).map(Value::take).unwrap_or_default())
}

impl Backend {
    pub async fn api(&self, url: &str, cancel: &CancellationToken) -> Result<Value, String> {
        let epoch = self.auth_epoch.load(Ordering::SeqCst);
        let session = self.session.lock().clone();
        let value = session.api_body(url, cancel).await?;
        if value["code"] == -101 && self.expire_account(epoch) {
            self.emit("authStateChanged", json!({"logged":false}));
        }
        api_data(value)
    }

    pub async fn play(
        &self,
        bvid: &str,
        cid: &Value,
        qn: u64,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        self.shared_play(bvid, cid, qn, cancel)
            .await
            .map(|v| (*v).clone())
    }

    pub(crate) async fn shared_play(
        &self,
        bvid: &str,
        cid: &Value,
        qn: u64,
        cancel: &CancellationToken,
    ) -> Result<Arc<Value>, String> {
        cancelled_request(cancel)?;
        let epoch = self.auth_epoch.load(Ordering::SeqCst);
        let key = format!("{bvid}:{cid}:{qn}");
        if let Some(data) = self.cached_play(&key) {
            return Ok(data);
        }
        let mut url = url::Url::parse("https://api.bilibili.com/x/player/playurl").unwrap();
        url.query_pairs_mut()
            .append_pair("bvid", bvid)
            .append_pair("cid", &cid.to_string())
            .append_pair("qn", &qn.to_string())
            .append_pair("fnval", "4048")
            .append_pair("fourk", "1");
        let data = self.api(url.as_str(), cancel).await?;
        cancelled_request(cancel)?;
        self.cache_play(bvid, cid, qn, data, epoch)
    }
    pub(super) fn cached_play(&self, key: &str) -> Option<Arc<Value>> {
        let mut cache = self.play_cache.lock();
        let (at, data) = cache.get(key)?;
        if at.elapsed() < CACHE_TTL {
            return Some(Arc::clone(data));
        }
        cache.remove(key);
        None
    }

    pub(super) fn cache_play(
        &self,
        bvid: &str,
        cid: &Value,
        qn: u64,
        data: Value,
        epoch: u64,
    ) -> Result<Arc<Value>, String> {
        // 同一 DASH 响应中的编码与画质共用一份播放数据。
        let mut qualities = vec![qn];
        if let Some(video) = data["dash"]["video"].as_array() {
            qualities.extend(video.iter().filter_map(|stream| stream["id"].as_u64()));
            qualities.sort_unstable();
            qualities.dedup();
        }
        let data = Arc::new(data);
        let mut cache = self.play_cache.lock();
        if self.auth_epoch.load(Ordering::SeqCst) != epoch {
            return Err("账号状态已变化，请重新解析".into());
        }
        let at = Instant::now();
        cache.retain(|_, (when, _)| at.duration_since(*when) < CACHE_TTL);
        for quality in qualities {
            let key = format!("{bvid}:{cid}:{quality}");
            if !cache.contains_key(&key) && cache.len() >= CACHE_LIMIT {
                if let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(key, _)| key.clone())
                {
                    cache.remove(&oldest);
                }
            }
            cache.insert(key, (at, data.clone()));
        }
        Ok(data)
    }
    pub fn invalidate_play(&self) {
        let mut cache = self.play_cache.lock();
        self.auth_epoch.fetch_add(1, Ordering::SeqCst);
        cache.clear();
    }
}

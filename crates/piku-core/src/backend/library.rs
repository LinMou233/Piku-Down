use super::{text, Backend};
use serde_json::{json, Value};

impl Backend {
    pub async fn library(&self, request: Value) -> Result<Value, String> {
        let account = self.account().await;
        if account["logged"] != true {
            return Err("请先扫码登录，再查看B站内容".into());
        }
        let kind = text(&request, "kind");
        let page = request["page"].as_u64().unwrap_or(1).max(1);
        let url = match kind {
            "folders" => format!(
                "https://api.bilibili.com/x/v3/fav/folder/created/list-all?up_mid={}&type=2",
                account["mid"]
            ),
            "favorites" => {
                let folder = request["folder"]
                    .as_u64()
                    .or_else(|| request["folder"].as_str().and_then(|s| s.parse().ok()))
                    .filter(|n| *n > 0)
                    .ok_or("请选择收藏夹")?;
                format!("https://api.bilibili.com/x/v3/fav/resource/list?media_id={folder}&pn={page}&ps=20&platform=web&order=mtime")
            }
            "later" => "https://api.bilibili.com/x/v2/history/toview".into(),
            "watched" => {
                let max = request["cursor"]["max"].as_u64().unwrap_or(0);
                let at = request["cursor"]["view_at"].as_u64().unwrap_or(0);
                format!("https://api.bilibili.com/x/web-interface/history/cursor?ps=30&type=archive&max={max}&view_at={at}&business=archive")
            }
            _ => return Err("不支持的内容类型".into()),
        };
        let data = self.api(&url, &self.lifetime).await?;
        Ok(library_page(kind, page, &request["cursor"], &data))
    }
}

fn library_page(kind: &str, page: u64, cursor: &Value, data: &Value) -> Value {
    if kind == "folders" {
        let folders = data["list"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| json!({"id": x["id"], "title": x["title"], "count": x["media_count"]}))
            .collect();
        return json!({"folders": Value::Array(folders)});
    }
    let raw = if kind == "favorites" {
        &data["medias"]
    } else {
        &data["list"]
    };
    let mut items = Vec::new();
    for item in raw.as_array().into_iter().flatten() {
        let bvid = item["bvid"]
            .as_str()
            .or_else(|| item["bv_id"].as_str())
            .or_else(|| item["history"]["bvid"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let aid = item["id"]
                    .as_u64()
                    .or_else(|| item["history"]["oid"].as_u64())
                    .unwrap_or(0);
                if aid == 0 {
                    String::new()
                } else {
                    format!("av{aid}")
                }
            });
        let available = match kind {
            "favorites" => item["type"] == 2 && item["attr"].as_i64().unwrap_or(0) == 0,
            "watched" => item["history"]["business"] == "archive",
            _ => item["state"].as_i64().unwrap_or(0) == 0,
        };
        if kind == "watched" && !available {
            continue;
        }
        items.push(json!({
            "id": bvid,
            "title": item["title"],
            "cover": item["pic"].as_str().or_else(|| item["cover"].as_str()).unwrap_or_default(),
            "owner": item["owner"]["name"].as_str()
                .or_else(|| item["upper"]["name"].as_str())
                .or_else(|| item["author_name"].as_str()).unwrap_or_default(),
            "duration": item["duration"],
            "available": available,
            "viewAt": item["view_at"],
        }));
    }
    let more = match kind {
        "favorites" => data["has_more"] == true,
        "watched" => {
            raw.as_array().is_some_and(|list| !list.is_empty())
                && data["cursor"]["view_at"].as_u64().unwrap_or(0) > 0
                && &data["cursor"] != cursor
        }
        _ => false,
    };
    json!({
        "items": Value::Array(items),
        "hasMore": more,
        "page": page,
        "cursor": data["cursor"],
        "total": data["info"]["media_count"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_history_keeps_timestamps_and_stops_on_repeated_cursor() {
        let data = json!({
            "list": [
                {"history":{"business":"archive","oid":123}, "view_at":100},
                {"history":{"business":"archive","bvid":"BV123"}, "view_at":90},
                {"history":{"business":"article"}, "view_at":80},
            ],
            "cursor":{"max":43,"view_at":80},
        });
        let result = library_page("watched", 1, &Value::Null, &data);
        assert_eq!(result["items"].as_array().unwrap().len(), 2);
        assert_eq!(result["items"][0]["id"], "av123");
        assert_eq!(result["items"][1]["viewAt"], 90);
        assert_eq!(result["hasMore"], true);
        assert_eq!(
            library_page("watched", 2, &data["cursor"], &data)["hasMore"],
            false
        );
    }
}

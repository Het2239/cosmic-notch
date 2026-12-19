//! Google Tasks: open tasks from all lists, shown in the Calendar tab;
//! ticking one off there marks it done.

use gtk::glib;
use serde_json::{Value, json};

use super::{Error, Google};

const API: &str = "https://tasks.googleapis.com/tasks/v1";

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub list_id: String,
    pub list: String,
    pub title: String,
    /// Local midnight of the due day (Google keeps only the date).
    pub due: Option<i64>,
    pub link: Option<String>,
}

fn url(parts: &[&str]) -> String {
    let mut u = reqwest::Url::parse(API).expect("tasks url");
    u.path_segments_mut().expect("base").extend(parts);
    u.into()
}

/// Open tasks on every list: overdue and soonest first, then undated.
pub async fn open(g: &Google) -> Result<Vec<Task>, Error> {
    let lists = g.get(&url(&["users", "@me", "lists"]), &[("maxResults", "50")]).await?;
    let mut all = Vec::new();
    for l in lists["items"].as_array().into_iter().flatten() {
        let (Some(list_id), name) = (l["id"].as_str(), l["title"].as_str().unwrap_or("")) else { continue };
        let v = g
            .get(&url(&["lists", list_id, "tasks"]), &[("showCompleted", "false"), ("showHidden", "false"), ("maxResults", "100")])
            .await?;
        all.extend(v["items"].as_array().into_iter().flatten().filter_map(|t| parse(t, list_id, name)));
    }
    all.sort_by_key(|t| (t.due.is_none(), t.due));
    Ok(all)
}

/// Marks a task done.
pub async fn complete(g: &Google, list_id: &str, id: &str) -> Result<(), Error> {
    g.patch(&url(&["lists", list_id, "tasks", id]), &json!({"status": "completed"})).await.map(|_| ())
}

fn parse(t: &Value, list_id: &str, list: &str) -> Option<Task> {
    if t["status"] == "completed" || t["deleted"] == true {
        return None;
    }
    let title = t["title"].as_str().unwrap_or("").trim();
    if title.is_empty() {
        return None; // an empty line in the list
    }
    Some(Task {
        id: t["id"].as_str()?.to_owned(),
        list_id: list_id.to_owned(),
        list: list.to_owned(),
        title: title.to_owned(),
        due: t["due"].as_str().and_then(due_day),
        link: t["webViewLink"].as_str().map(str::to_owned),
    })
}

/// "2026-12-19T00:00:00.000Z" → local midnight of 19 Dec.
fn due_day(s: &str) -> Option<i64> {
    let mut p = s.get(..10)?.split('-').filter_map(|x| x.parse::<i32>().ok());
    let (y, m, d) = (p.next()?, p.next()?, p.next()?);
    glib::DateTime::from_local(y, m, d, 0, 0, 0.0).ok().map(|d| d.to_unix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tasks() {
        let t = parse(&json!({"id": "t1", "title": " Pay rent ", "status": "needsAction", "due": "2026-12-19T00:00:00.000Z"}), "L", "My Tasks").unwrap();
        assert_eq!(t.title, "Pay rent");
        assert_eq!(t.due, glib::DateTime::from_local(2026, 12, 19, 0, 0, 0.0).ok().map(|d| d.to_unix()));
        assert!(parse(&json!({"id": "t2", "title": "x", "status": "completed"}), "L", "").is_none());
        assert!(parse(&json!({"id": "t3", "title": ""}), "L", "").is_none());
        assert_eq!(parse(&json!({"id": "t4", "title": "Someday"}), "L", "").unwrap().due, None);
        assert_eq!(url(&["lists", "a/b", "tasks"]), "https://tasks.googleapis.com/tasks/v1/lists/a%2Fb/tasks");
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Makes a throwaway task, ticks it off as the notch does, checks
    /// Google's copy, and deletes it:
    /// `cargo test tasks_complete_roundtrip -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn tasks_complete_roundtrip() {
        let g = Google::default();
        let lists = g.get(&url(&["users", "@me", "lists"]), &[]).await.expect("lists");
        let list = lists["items"][0]["id"].as_str().expect("a list").to_owned();
        let made = g.post(&url(&["lists", &list, "tasks"]), &json!({"title": "cosmic-notch test (safe to delete)"})).await.expect("create");
        let id = made["id"].as_str().unwrap().to_owned();
        let r = complete(&g, &list, &id).await;
        println!("complete: {r:?}");
        let after = g.get(&url(&["lists", &list, "tasks", &id]), &[]).await;
        println!("status on Google: {:?}", after.as_ref().map(|v| v["status"].clone()));
        let open_ids: Vec<String> = open(&g).await.unwrap().into_iter().map(|t| t.id).collect();
        println!("still listed as open: {}", open_ids.contains(&id));
        let del = g.send_delete(&url(&["lists", &list, "tasks", &id])).await;
        println!("deleted: {:?}", del.is_ok());
    }
}

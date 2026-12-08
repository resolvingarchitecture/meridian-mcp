//! Which Meridian context a working folder uses. The user chooses it (from the list, or by creating one), it is remembered
//! for that folder so the next session in it continues there, and it changes only when the user chooses another. No tool
//! that reads or writes a context runs without one chosen, and none is quietly picked for the user.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A context a folder was chosen to use.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Chosen {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

pub const NONE_CHOSEN: &str = "No context has been chosen for this folder. Call `meridian_contexts` (action `list`), show the user \
    the list, and ask which one to use or whether to create a new one. Do not choose for them. Then call it again with action \
    `select` (or `create`) and `chosen_by_user: true`.";

/// Remembers the choice per working folder, in a file in the config folder.
pub struct Choices {
    path: Option<PathBuf>,
    chosen: Mutex<BTreeMap<String, Chosen>>,
}

impl Choices {
    pub fn open() -> Self {
        Self::at(crate::store::config_dir().map(|d| d.join("contexts.json")))
    }

    pub fn at(path: Option<PathBuf>) -> Self {
        let chosen = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, chosen: Mutex::new(chosen) }
    }

    pub fn get(&self, folder: &Path) -> Option<Chosen> {
        self.chosen.lock().ok()?.get(&key(folder)).cloned()
    }

    /// Records the user's choice for the folder, replacing an earlier one. Kept for this run even if the file cannot be written.
    pub fn set(&self, folder: &Path, chosen: Chosen) -> Result<(), String> {
        let mut map = self.chosen.lock().map_err(|_| "the context choices are unavailable".to_string())?;
        map.insert(key(folder), chosen);
        let Some(path) = &self.path else { return Ok(()) };
        let text = serde_json::to_string_pretty(&*map).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not remember the choice: {e}"))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| format!("could not remember the choice: {e}"))
    }
}

fn key(folder: &Path) -> String {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()).to_string_lossy().into_owned()
}

/// The context a call uses: the one chosen for the folder. A call that names another one is refused, because switching is
/// the user's decision and goes through `select`.
pub fn resolve(chosen: Option<&Chosen>, given: Option<&str>) -> Result<String, String> {
    let Some(chosen) = chosen else { return Err(NONE_CHOSEN.to_string()) };
    match given.map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) if g != chosen.id => Err(format!(
            "`{g}` is not the context chosen for this folder ({}{}). If the user wants to switch, call `meridian_contexts`, show \
             them the list and ask; then `select` with `chosen_by_user: true`.",
            chosen.id,
            chosen.name.as_deref().map(|n| format!(", \"{n}\"")).unwrap_or_default()
        )),
        _ => Ok(chosen.id.clone()),
    }
}

/// The contexts a list reply holds as (id, name), whether it is an array or an object holding one.
pub fn entries(reply: &serde_json::Value) -> Vec<(String, Option<String>)> {
    let list = match reply {
        serde_json::Value::Array(a) => Some(a),
        serde_json::Value::Object(o) => o.values().find_map(|v| v.as_array()),
        _ => None,
    };
    list.map(|a| {
        a.iter()
            .filter_map(|e| {
                let id = e.get("contextId").or_else(|| e.get("projectId")).or_else(|| e.get("id")).and_then(|v| v.as_str())?.to_owned();
                Some((id, e.get("name").and_then(|v| v.as_str()).map(str::to_owned)))
            })
            .collect()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("meridian-contexts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn chosen(id: &str, name: &str) -> Chosen {
        Chosen { id: id.into(), name: Some(name.into()) }
    }

    #[test]
    fn nothing_runs_until_a_context_is_chosen_and_the_refusal_says_to_ask_the_user() {
        let err = resolve(None, Some("abc")).unwrap_err();
        assert!(err.contains("show the user") && err.contains("Do not choose for them"), "{err}");
        assert!(resolve(None, None).is_err());
    }

    #[test]
    fn the_chosen_context_is_used_whether_or_not_the_call_names_it() {
        let c = chosen("c1", "Payments");
        assert_eq!(resolve(Some(&c), None).unwrap(), "c1");
        assert_eq!(resolve(Some(&c), Some("c1")).unwrap(), "c1");
        assert_eq!(resolve(Some(&c), Some("  ")).unwrap(), "c1");
    }

    #[test]
    fn naming_another_context_is_refused_because_switching_is_the_users_choice() {
        let err = resolve(Some(&chosen("c1", "Payments")), Some("c2")).unwrap_err();
        assert!(err.contains("`c2` is not the context chosen") && err.contains("Payments") && err.contains("chosen_by_user"), "{err}");
    }

    #[test]
    fn the_choice_is_remembered_per_folder_across_runs_and_can_be_changed() {
        let home = temp();
        let file = home.join("contexts.json");
        let (a, b) = (temp(), temp());

        let first = Choices::at(Some(file.clone()));
        assert!(first.get(&a).is_none());
        first.set(&a, chosen("c1", "Payments")).unwrap();
        first.set(&b, chosen("c2", "Ledger")).unwrap();

        let next_session = Choices::at(Some(file.clone()));
        assert_eq!(next_session.get(&a), Some(chosen("c1", "Payments")));
        assert_eq!(next_session.get(&b), Some(chosen("c2", "Ledger")), "each folder has its own");

        next_session.set(&a, chosen("c3", "Billing")).unwrap();
        assert_eq!(Choices::at(Some(file)).get(&a), Some(chosen("c3", "Billing")), "changed, and the change is kept");
        for d in [home, a, b] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn without_a_config_folder_the_choice_still_holds_for_the_run() {
        let c = Choices::at(None);
        let d = temp();
        c.set(&d, chosen("c1", "x")).unwrap();
        assert_eq!(c.get(&d).unwrap().id, "c1");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn a_list_reply_is_read_as_an_array_or_an_object_holding_one() {
        let flat = json!([{ "projectId": "c1", "name": "Payments" }, { "projectId": "c2" }]);
        let wrapped = json!({ "projects": [{ "projectId": "c1", "name": "Payments" }] });
        assert_eq!(entries(&flat), vec![("c1".into(), Some("Payments".into())), ("c2".into(), None)]);
        assert_eq!(entries(&wrapped).len(), 1);
        assert!(entries(&json!({ "error": "x" })).is_empty());
    }
}

use std::path::Path;

use serde_json::{Value as Json, json};

const SIDEBAR: &str = "screens%2Fshell%2Fsidebar.luau%3A%3Ashell_sidebar_";
const VIEW: &str = "screens%2Fshell%2Fview.luau%3A%3Ashell_";
const PREFS: &str = "screens%2Fsettings%2Fprefs.luau%3A%3Asettings_";

fn carried(settings: &Json) -> Vec<(String, Json)> {
    let mut out = Vec::new();
    let sidebar = |name: &str| format!("{SIDEBAR}{name}.json");
    for (from, to) in [
        ("sidebarCompact", "compact"),
        ("sidebarShowProjectIcon", "show_project_icon"),
        ("sidebarShowHarness", "show_harness"),
        ("sidebarShowBranch", "show_branch"),
        ("sidebarShowPullRequest", "show_pr"),
        ("sidebarShowProjectFilter", "show_project_filter"),
        ("sidebarShowArchived", "show_archived"),
    ] {
        if let Some(on) = settings[from].as_bool() {
            out.push((sidebar(to), json!(on)));
        }
    }
    if let Some(width) = settings["sidebarWidth"].as_f64() {
        out.push((sidebar("width"), json!(width)));
    }
    match settings["sidebarSort"].as_str() {
        Some("lastUpdated") => out.push((sidebar("sort"), json!("updated"))),
        Some("created") => out.push((sidebar("sort"), json!("created"))),
        _ => {}
    }
    match settings["sidebarOrganization"].as_str() {
        Some("byProject") => out.push((sidebar("organize"), json!(["project"]))),
        Some("byDevice") => out.push((sidebar("organize"), json!(["device"]))),
        Some("inOneList") => out.push((sidebar("organize"), json!([]))),
        _ => {}
    }
    if let Some(shut) = settings["sidebarCollapsed"].as_bool() {
        out.push((format!("{VIEW}collapsed.json"), json!(shut)));
    }
    for (from, to) in [
        ("codexVoice", "codex_voice"),
        ("codexVoiceDevice", "codex_voice_device"),
    ] {
        if let Some(value) = settings[from].as_str().filter(|s| !s.is_empty()) {
            out.push((format!("{PREFS}{to}.json"), json!(value)));
        }
    }
    out
}

fn carry_into(state: &Path, settings: &Json) {
    let wanted = carried(settings);
    if wanted.is_empty() || std::fs::create_dir_all(state).is_err() {
        return;
    }
    for (name, value) in wanted {
        let file = state.join(name);
        if !file.exists() {
            let _ = std::fs::write(file, value.to_string());
        }
    }
}

pub fn carry(ui_settings: Option<&Path>, state: Option<&Path>) {
    let (Some(from), Some(state)) = (ui_settings, state) else { return };
    let Some(settings) = std::fs::read(from).ok().and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok()) else {
        return;
    };
    carry_into(state, &settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(state: &Path, name: &str) -> Json {
        serde_json::from_slice(&std::fs::read(state.join(format!("{SIDEBAR}{name}.json"))).unwrap()).unwrap()
    }

    #[test]
    fn the_sidebar_comes_across_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let settings = json!({
            "sidebarOrganization": "byDevice", "sidebarSort": "created", "sidebarCompact": false,
            "sidebarShowHarness": false, "sidebarShowPullRequest": false, "sidebarWidth": 293.5,
            "sidebarCollapsed": true,
        });
        carry_into(dir.path(), &settings);
        assert_eq!(read(dir.path(), "organize"), json!(["device"]));
        assert_eq!(read(dir.path(), "sort"), json!("created"));
        assert_eq!(read(dir.path(), "compact"), json!(false));
        assert_eq!(read(dir.path(), "show_harness"), json!(false));
        assert_eq!(read(dir.path(), "show_pr"), json!(false));
        assert_eq!(read(dir.path(), "width"), json!(293.5));
        assert!(dir.path().join(format!("{VIEW}collapsed.json")).exists());
        assert!(!dir.path().join(format!("{SIDEBAR}show_branch.json")).exists());
    }

    #[test]
    fn what_you_changed_here_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join(format!("{SIDEBAR}sort.json"));
        std::fs::write(&mine, "\"updated\"").unwrap();
        carry_into(dir.path(), &json!({ "sidebarSort": "created", "sidebarCompact": false }));
        assert_eq!(read(dir.path(), "sort"), json!("updated"));
        assert_eq!(read(dir.path(), "compact"), json!(false));
    }

    #[test]
    fn codex_voice_prefs_carry_without_overwriting_existing_values() {
        let dir = tempfile::tempdir().unwrap();
        carry_into(
            dir.path(),
            &json!({
                "codexVoice": "ember",
                "codexVoiceDevice": "fedora-box",
            }),
        );
        let voice_file = dir.path().join(format!("{PREFS}codex_voice.json"));
        let device_file = dir.path().join(format!("{PREFS}codex_voice_device.json"));
        assert_eq!(
            serde_json::from_slice::<Json>(&std::fs::read(&voice_file).unwrap()).unwrap(),
            json!("ember")
        );
        assert_eq!(
            serde_json::from_slice::<Json>(&std::fs::read(&device_file).unwrap()).unwrap(),
            json!("fedora-box")
        );

        // Existing local values stay intact and empty/null values are ignored
        let dir2 = tempfile::tempdir().unwrap();
        let existing_voice = dir2.path().join(format!("{PREFS}codex_voice.json"));
        std::fs::write(&existing_voice, "\"juniper\"").unwrap();
        carry_into(
            dir2.path(),
            &json!({
                "codexVoice": "ember",
                "codexVoiceDevice": "",
            }),
        );
        assert_eq!(
            serde_json::from_slice::<Json>(&std::fs::read(&existing_voice).unwrap()).unwrap(),
            json!("juniper")
        );
        assert!(!dir2.path().join(format!("{PREFS}codex_voice_device.json")).exists());
    }

    #[test]
    fn no_file_or_a_broken_one_carries_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        carry(Some(&dir.path().join("missing.json")), Some(&state));
        assert!(!state.exists());
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "{").unwrap();
        carry(Some(&broken), Some(&state));
        assert!(!state.exists());
    }
}

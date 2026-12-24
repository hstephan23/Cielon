import json
import pathlib
import re
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "ci"))

import plan  # noqa: E402


def files(*paths, patch=""):
    return [{"filename": p, "patch": patch} for p in paths]


def selected(suites):
    return {name for name, on in suites.items() if on}


class PlanTests(unittest.TestCase):
    def test_docs_only_runs_nothing(self):
        self.assertEqual(selected(plan.plan(files("README.md", "docs/ci.md"), "fast")), set())

    def test_crate_change_on_a_pull_request_stays_on_linux(self):
        suites = plan.plan(files("crates/mcp/src/server.rs", patch="+let width = 3;"), "fast")
        self.assertEqual(selected(suites), {"core"})

    def test_crate_change_on_main_runs_every_platform_it_touches(self):
        suites = plan.plan(files("crates/mcp/src/server.rs", patch="+let width = 3;"), "full")
        self.assertEqual(selected(suites), {"core", "windows", "macos", "android"})

    def test_platform_code_selects_its_platform(self):
        windows = plan.plan(files("crates/mcp/src/server.rs", patch='+#[cfg(windows)]\n+fn f() {}'), "fast")
        self.assertTrue(windows["windows"])
        self.assertFalse(windows["macos"])
        macos = plan.plan(files("crates/preview/src/browser.rs", patch="+    let view: WKWebView = make();"), "fast")
        self.assertTrue(macos["macos"])
        self.assertFalse(macos["windows"])
        both = plan.plan(files("crates/term/src/pty.rs", patch='+#[cfg(target_os = "linux")]'), "fast")
        self.assertTrue(both["windows"] and both["macos"])
        unix = plan.plan(files("crates/term/src/pty.rs", patch='+    if cfg!(unix) {'), "fast")
        self.assertTrue(unix["windows"] and unix["macos"])
        objc = plan.plan(files("crates/notify/src/mac.rs", patch='+    let app: id = msg_send![class!(NSApp), sharedApplication];'), "fast")
        self.assertTrue(objc["macos"])

    def test_comments_and_window_identifiers_do_not_count(self):
        for patch in ("+    /// it has no page (Windows), the search finds none of it.",
                      "+        cx.refresh_windows();",
                      "+        .usage_windows",
                      "+    // content leaves the keyboard with the page. AppKit gives it back",
                      "+let x = 1; // as zui does on Windows"):
            suites = plan.plan(files("crates/mcp/src/a.rs", patch=patch), "fast")
            self.assertFalse(suites["windows"] or suites["macos"], patch)

    def test_context_lines_do_not_count(self):
        patch = " #[cfg(windows)]\n fn f() {}\n+let x = 1;"
        self.assertFalse(plan.plan(files("crates/mcp/src/a.rs", patch=patch), "fast")["windows"])

    def test_platform_file_names_count(self):
        suites = plan.plan(files("crates/notify/src/platform/windows.rs", patch="+let x = 1;"), "fast")
        self.assertTrue(suites["windows"])
        self.assertTrue(plan.plan(files("crates/notify/src/platform/macos.rs", patch="+let x = 1;"), "fast")["macos"])
        self.assertFalse(plan.plan(files("crates/term/src/window_list.rs", patch="+let x = 1;"), "fast")["windows"])

    def test_rust_file_without_a_diff_is_treated_as_platform_specific(self):
        suites = plan.plan([{"filename": "crates/engine/src/huge.rs"}], "fast")
        self.assertTrue(suites["windows"] and suites["macos"])

    def test_lockfile_runs_every_rust_suite(self):
        suites = plan.plan(files("Cargo.lock"), "fast")
        self.assertEqual(selected(suites), {"core", "cursor", "windows", "macos", "ios", "android", "zgx"})

    def test_mobile_core_selects_ios_and_android(self):
        suites = plan.plan(files("crates/sync/src/lib.rs", patch="+let x = 1;"), "fast")
        self.assertTrue(suites["ios"])
        self.assertFalse(suites["android"])
        self.assertFalse(suites["windows"])
        self.assertTrue(plan.plan(files("crates/mobile/src/lib.rs", patch="+let x = 1;"), "fast")["android"])
        self.assertTrue(plan.plan(files("crates/sync/src/lib.rs", patch="+x"), "full")["android"])

    def test_renamed_from_counts(self):
        f = [{"filename": "docs/x.md", "previous_filename": "apps/ios/Cielon/X.swift", "patch": ""}]
        self.assertTrue(plan.plan(f, "fast")["ios"])

    def test_ci_changes_run_everything(self):
        daytime = set(plan.SUITE_JOBS) - set(plan.NIGHTLY_SUITES)
        self.assertEqual(selected(plan.plan(files("scripts/ci/admit.py"), "fast")), daytime)
        self.assertEqual(selected(plan.plan(None, "fast")), daytime)
        self.assertTrue(all(plan.plan(None, "full", nightly=True).values()))

    def test_voice_runs_only_nightly(self):
        change = files("crates/audio/src/aec.rs", patch="+let x = 1;")
        self.assertFalse(plan.plan(change, "fast")["voice"])
        self.assertFalse(plan.plan(change, "full")["voice"])
        self.assertTrue(plan.plan(change, "full", nightly=True)["voice"])

    def test_zgx_runs_for_its_app_and_the_crates_it_builds(self):
        zgx = ["crates/engine/**", "crates/proto/**"]
        self.assertEqual(selected(plan.plan(files("apps/zgx/ui/app.luau"), "fast", zgx=zgx)), {"zgx"})
        self.assertEqual(selected(plan.plan(files("apps/zgx/plugins-sdk/zeron.luau"), "fast", zgx=zgx)), {"zgx"})
        self.assertIn("zgx", selected(plan.plan(files("crates/engine/src/plugins/mod.rs"), "fast", zgx=zgx)))
        self.assertNotIn("zgx", selected(plan.plan(files("crates/mobile/src/lib.rs"), "fast", zgx=zgx)))
        self.assertIn("zgx", selected(plan.plan(files("crates/visual/src/lib.rs"), "fast")))
        self.assertIn(("zgx-windows", "windows"), plan.SUITE_JOBS["zgx"])
        zgx_counts = plan.reservation(
            plan.jobs_to_run(plan.plan(files("apps/zgx/ui/app.luau"), "fast", zgx=zgx)),
            "pull_request",
            "refs/pull/1/merge",
        )
        self.assertEqual(zgx_counts, {"linux": 2, "windows": 1, "macos": 1})

    def test_edge_and_installer(self):
        self.assertEqual(selected(plan.plan(files("edge/src/coordinator.ts"), "fast")), {"edge"})
        self.assertEqual(selected(plan.plan(files("edge/src/install.sh"), "fast")), {"edge", "installer"})
        self.assertEqual(selected(plan.plan(files("apps/admin-web/src/App.tsx"), "fast")), {"edge"})
        self.assertEqual(selected(plan.plan(files("apps/card-web/site/index.html"), "fast")), {"edge"})
        self.assertFalse(plan.plan(files("edge/package-lock.json"), "full")["macos"])

    def test_contracts_trigger_core_and_edge(self):
        self.assertEqual(selected(plan.plan(files("contracts/protocol.json"), "fast")), {"core", "edge"})
        self.assertEqual(selected(plan.plan(files("contracts/protocol.json"), "full")), {"core", "edge"})

    def test_sim_oracles_trigger_core(self):
        for tier in ("fast", "full"):
            self.assertTrue(plan.plan(files("crates/sim/tests/sim_oracles.rs"), tier)["core"])

    def test_voice_and_microvm_host_trigger_core(self):
        self.assertEqual(selected(plan.plan(files("crates/voice/src/lib.rs", patch="+let x = 1;"), "fast")), {"core"})
        self.assertEqual(
            selected(plan.plan(files("crates/microvm-host/src/lib.rs", patch="+let x = 1;"), "fast")),
            {"core"},
        )
        self.assertIn("core", selected(plan.plan(files("crates/plugin-guard/src/lib.rs", patch="+let x = 1;"), "fast")))
        self.assertIn("core", selected(plan.plan(files("crates/preview-label/src/lib.rs", patch="+let x = 1;"), "fast")))
        self.assertEqual(
            selected(plan.plan(files("crates/term-link/src/lib.rs", patch="+let x = 1;"), "fast")),
            {"core", "ios"},
        )

    def test_version_bumps_select_nothing(self):
        bump = [{"filename": "Cargo.toml", "patch": '@@ -37 +37 @@\n-version = "0.2.126"\n+version = "0.2.127"'},
                {"filename": "Cargo.lock", "patch": ' name = "cielon-engine"\n-version = "0.2.126"\n+version = "0.2.127"'}]
        self.assertEqual(selected(plan.plan(bump, "full")), set())
        dep = [{"filename": "Cargo.lock",
                "patch": '-version = "1.0.1"\n+version = "1.0.2"\n-checksum = "aa"\n+checksum = "bb"'}]
        self.assertTrue(plan.plan(dep, "fast")["core"])

    def test_jobs_and_steps_for_their_own_files(self):
        change = files("crates/mcp/src/server.rs", patch='+#[cfg(windows)]\n+fn f() {}')
        suites = plan.plan(change, "fast")
        off, flags = plan.gated(change, "fast", suites)
        self.assertEqual(off, {"windows": ["app"]})
        self.assertEqual(flags, {})
        app = files("crates/mobile/src/lib.rs", "apps/cielon/src/main.rs", patch="+x")
        off, flags = plan.gated(app, "fast", plan.plan(app, "fast"))
        self.assertNotIn("windows", off)
        self.assertNotIn("ios", off)
        sync = files("crates/sync/src/lib.rs", patch="+x")
        self.assertEqual(plan.gated(sync, "fast", plan.plan(sync, "fast"))[0], {"ios": ["ios-tests"]})
        full_off, full_flags = plan.gated(change, "full", plan.plan(change, "full"))
        self.assertEqual(full_off, {})
        self.assertEqual(full_flags, {})

    def test_optional_steps_for_their_own_files(self):
        self.addCleanup(setattr, plan, "FLAG_PATHS", plan.FLAG_PATHS)
        self.addCleanup(setattr, plan, "NIGHTLY_FLAGS", plan.NIGHTLY_FLAGS)
        plan.FLAG_PATHS = {("core", "slow"): ["crates/preview/**"], ("macos", "extra"): ["crates/text/**"]}
        plan.NIGHTLY_FLAGS = (("core", "slow"),)
        own = files("crates/preview/src/view.rs", patch='+let a = 1;')
        self.assertEqual(plan.gated(own, "fast", plan.plan(own, "fast"))[1], {})
        self.assertEqual(plan.gated(own, "fast", plan.plan(own, "fast"), nightly=True)[1], {"core": ["slow"]})
        other = files("crates/mcp/src/server.rs", patch='+let a = 1;')
        self.assertEqual(plan.gated(other, "fast", plan.plan(other, "fast"), nightly=True)[1], {})
        self.assertEqual(plan.gated(other, "full", plan.plan(other, "full"))[1], {"macos": ["extra"]})
        nightly = plan.gated(other, "full", plan.plan(other, "full", nightly=True), nightly=True)
        self.assertEqual(nightly[1], {"core": ["slow"], "macos": ["extra"]})

    def test_reservation(self):
        suites = plan.plan(files("Cargo.lock"), "full", nightly=True)
        counts = plan.reservation(plan.jobs_to_run(suites), "pull_request", "refs/pull/1/merge")
        self.assertEqual(counts, {"linux": 7, "windows": 4, "macos": 3})
        main = plan.reservation(plan.jobs_to_run(suites), "push", "refs/heads/main")
        self.assertEqual(main["linux"], 8)
        self.assertEqual(plan.format_reservation(counts), "linux=7 windows=4 macos=3")
        daytime = plan.reservation(plan.jobs_to_run(plan.plan(files("Cargo.lock"), "full")), "push",
                                   "refs/heads/main")
        self.assertEqual(daytime, {"linux": 7, "windows": 3, "macos": 3})
        self.assertEqual(plan.reservation(plan.jobs_to_run({s: False for s in plan.SUITE_JOBS}), "push",
                                          "refs/heads/main"),
                         {"linux": 1, "windows": 0, "macos": 0})


def _strip_yaml_scalar(raw: str) -> str:
    value = raw.strip()
    if value and value[0] in ("'", '"'):
        quote = value[0]
        end = value.find(quote, 1)
        if end != -1:
            return value[1:end]
    return re.sub(r"\s+#.*$", "", value).strip()


def _parse_workflow_stdlib(text: str) -> dict:
    section = None
    in_workflow_call = False
    in_inputs = False
    current_input = None
    current_job = None
    jobs: dict[str, dict[str, str]] = {}
    native_oses_default: str | None = None

    for raw in text.splitlines():
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        line = raw.strip()
        if indent == 0:
            section = line.split(":", 1)[0].strip() if ":" in line else None
            in_workflow_call = False
            in_inputs = False
            current_input = None
            current_job = None
            continue
        if section == "jobs":
            if indent == 2 and ":" in line:
                current_job = line.split(":", 1)[0].strip()
                jobs.setdefault(current_job, {})
            elif indent == 4 and current_job and line.startswith("runs-on:"):
                jobs[current_job]["runs-on"] = _strip_yaml_scalar(line.split(":", 1)[1])
        elif section == "on":
            if indent == 2:
                in_workflow_call = line.startswith("workflow_call:")
                in_inputs = False
                current_input = None
            elif in_workflow_call and indent == 4:
                in_inputs = line.startswith("inputs:")
                current_input = None
            elif in_inputs and indent == 6 and ":" in line:
                current_input = line.split(":", 1)[0].strip()
            elif current_input == "native-oses" and indent == 8 and line.startswith("default:"):
                native_oses_default = _strip_yaml_scalar(line.split(":", 1)[1])

    spec: dict = {"jobs": jobs}
    if native_oses_default is not None:
        spec["on"] = {"workflow_call": {"inputs": {"native-oses": {"default": native_oses_default}}}}
    return spec


def _load_workflow(text: str) -> dict:
    try:
        import yaml
    except ImportError:
        return _parse_workflow_stdlib(text)
    return yaml.safe_load(text)


class WorkflowConsistencyTests(unittest.TestCase):

    SUITES = {
        "core": ("ui-tests.yml", ["core-tests"]),
        "cursor": ("cursor-compatibility.yml", ["cursor-compatibility"]),
        "edge": ("preview-tests.yml", ["edge"]),
        "installer": ("linux-installer.yml", ["desktop-entry"]),
        "voice": ("voice-tests.yml", ["offline-linux", "windows-runtime"]),
        "windows": ("windows.yml", ["tests", "app"]),
        "macos": ("macos.yml", ["macos-native"]),
        "ios": ("macos.yml", ["ios-core", "ios-tests"]),
        "android": ("android.yml", ["apk"]),
        "zgx": ("zgx-tests.yml", ["zgx-macos", "zgx-linux", "zgx-windows"]),
    }

    def test_job_runners_match(self):
        self.assertEqual(set(self.SUITES), set(plan.SUITE_JOBS))
        workflows = ROOT / ".github" / "workflows"
        recorded_by_workflow: dict[str, set[str]] = {}
        for suite, (workflow, jobs) in self.SUITES.items():
            text = (workflows / workflow).read_text()
            spec = _load_workflow(text)
            stdlib_spec = _parse_workflow_stdlib(text)
            runners = []
            for job in jobs:
                runs_on = spec["jobs"][job]["runs-on"]
                self.assertEqual(runs_on, stdlib_spec["jobs"][job]["runs-on"], (workflow, job))
                if "matrix.os" in runs_on:
                    default = spec.get("on", spec.get(True))["workflow_call"]["inputs"]["native-oses"]["default"]
                    labels = [(f"{job}-{os}", os) for os in json.loads(default)]
                else:
                    labels = [(job, runs_on)]
                for marker, label in labels:
                    runner = "windows" if "windows" in label else "macos" if "macos" in label else "linux"
                    runners.append((marker, runner))
                    recorded = marker if "matrix.os" not in runs_on else f"{job}-${{{{ matrix.os }}}}"
                    self.assertIn(f"key: ${{{{ inputs.pass-key }}}}-{recorded}", text, (suite, marker))
                    recorded_by_workflow.setdefault(workflow, set()).add(recorded)
            self.assertEqual(sorted(runners), sorted(plan.SUITE_JOBS[suite]), suite)
        for workflow, expected_markers in recorded_by_workflow.items():
            text = (workflows / workflow).read_text()
            actual_markers = {
                _strip_yaml_scalar(m)
                for m in re.findall(r"key:\s*\$\{\{\s*inputs\.pass-key\s*\}\}-(.+)", text)
            }
            self.assertEqual(actual_markers, expected_markers, workflow)

    def test_every_suite_is_called(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
        for suite in plan.SUITE_JOBS:
            self.assertIn(f"suites).{suite}", ci, suite)
            self.assertIn(f"keys).{suite} ||", ci, suite)


if __name__ == "__main__":
    unittest.main()

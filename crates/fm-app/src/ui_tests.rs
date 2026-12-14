//! The app driven off-screen with simulated clicks and keys (egui_kittest).
//!
//! Each test opens Explorer Lite on its own scratch folder under the temp
//! folder, with its own settings file and the Windows clipboard switched off,
//! so nothing of the person running the tests is touched. Deleted test files
//! go to the Recycle Bin and are restored by the undo steps.

use super::*;
use eframe::egui::{Event, PointerButton, Role};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use std::fs;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Ctrl as Windows reports it: egui's `command` is Ctrl on Windows.
const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };
const CTRL_SHIFT: Modifiers = Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: true };

/// The settings file and some helpers are shared: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A scratch folder with a few items, removed again afterwards.
struct Scratch {
    dir: PathBuf,
    settings: PathBuf,
    _one: MutexGuard<'static, ()>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        let _ = fs::remove_file(&self.settings);
        // Undoing a copy sends the copy to the Recycle Bin, as the app should.
        // Remove this test's own items from it again (only those that came
        // from this test's scratch folder), so test runs leave nothing behind.
        #[cfg(windows)]
        if let Ok(items) = trash::os_limited::list() {
            let ours: Vec<_> = items.into_iter().filter(|i| i.original_parent.starts_with(&self.dir)).collect();
            if !ours.is_empty() {
                let _ = trash::os_limited::purge_all(ours);
            }
        }
    }
}

fn scratch(name: &str) -> Scratch {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir();
    let dir = base.join(format!("el-ui-{name}-{}", std::process::id()));
    let settings = base.join(format!("el-ui-{name}-{}.json", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&settings);
    fs::create_dir_all(dir.join("Sub")).unwrap();
    fs::write(dir.join("alpha.txt"), "alpha").unwrap();
    fs::write(dir.join("beta.txt"), "beta beta beta").unwrap();
    fs::write(dir.join("Sub").join("inner.txt"), "inner").unwrap();
    fm_core::settings::use_file_for_tests(settings.clone());
    Scratch { dir, settings, _one: one }
}

/// Explorer Lite opened on `dir`, its listing loaded.
fn open(dir: &Path) -> Harness<'static, App> {
    let target = dir.display().to_string();
    let mut h = Harness::builder().with_size(egui::vec2(1100.0, 700.0)).build_eframe(move |cc| {
        let mut app = App::early(vec![fm_core::cli::Request::Open(target)], false);
        app.system_clipboard = false;
        app.attach(cc);
        app
    });
    wait(&mut h, "the folder to be listed", |a| !a.tabs[a.active].is_busy());
    h
}

/// Run frames until `done` holds (background work: listings, copies, menus).
fn wait(h: &mut Harness<'_, App>, what: &str, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        h.step();
        if done(h.state()) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.step();
}

/// A few frames for clicks and keys to be handled.
fn settle(h: &mut Harness<'_, App>) {
    for _ in 0..4 {
        h.step();
    }
}

/// Windows (Settings, dialogs) take a few frames to size themselves and settle
/// where they belong; click their contents only after that.
fn settle_window(h: &mut Harness<'_, App>) {
    for _ in 0..30 {
        h.step();
    }
}

fn tab(a: &App) -> &Tab {
    &a.tabs[a.active]
}

/// The names shown in the list, in order.
fn shown(a: &App) -> Vec<String> {
    let t = tab(a);
    t.visible(a.settings.show_hidden).iter().map(|&i| t.entries[i].name.clone()).collect()
}

fn selected_names(a: &App) -> Vec<String> {
    let mut v: Vec<String> = tab(a).selected.iter().map(|p| fm_core::entry::display_name(p)).collect();
    v.sort();
    v
}

/// The file list row for `name`.
fn row_rect(h: &Harness<'_, App>, name: &str) -> egui::Rect {
    h.get_by_role_and_label(Role::ListItem, name).rect()
}

fn click_row(h: &mut Harness<'_, App>, name: &str) {
    h.get_by_role_and_label(Role::ListItem, name).click();
    settle(h);
}

/// Press and release a mouse button at a point.
fn click_at(h: &mut Harness<'_, App>, pos: egui::Pos2, button: PointerButton) {
    h.hover_at(pos);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
    }
    settle(h);
}

fn key(h: &mut Harness<'_, App>, modifiers: Modifiers, k: Key) {
    h.key_press_modifiers(modifiers, k);
    settle(h);
}

fn type_text(h: &mut Harness<'_, App>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

fn no_tasks_running(a: &App) -> bool {
    a.jobs.iter().all(|j| j.finished.is_some())
}

// ------------------------------------------------------------------ listing

#[test]
fn lists_a_folder_with_folders_first_and_counts_it() {
    let s = scratch("list");
    let mut h = open(&s.dir);
    assert_eq!(shown(h.state()), ["Sub", "alpha.txt", "beta.txt"]);
    for name in ["Sub", "alpha.txt", "beta.txt"] {
        h.get_by_role_and_label(Role::ListItem, name);
    }
    h.get_by_label("3 items");
    // The sidebar is there, with Settings at its bottom.
    h.get_by_role_and_label(Role::ListItem, "Home");
    h.get_by_role_and_label(Role::ListItem, "Settings");
    settle(&mut h);
}

#[test]
fn an_empty_folder_says_so_and_a_missing_one_shows_an_error() {
    let s = scratch("empty");
    let empty = s.dir.join("Empty");
    fs::create_dir_all(&empty).unwrap();
    let h = open(&empty);
    h.get_by_label("This folder is empty.");
    drop(h);

    let missing = s.dir.join("Not here");
    let mut h = open(&missing);
    assert!(tab(h.state()).error.is_some(), "a missing folder reports an error");
    settle(&mut h);
}

// --------------------------------------------------------------- navigation

#[test]
fn enter_opens_a_folder_back_returns_and_up_selects_where_you_came_from() {
    let s = scratch("nav");
    let mut h = open(&s.dir);
    click_row(&mut h, "Sub");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "Sub to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    assert_eq!(shown(h.state()), ["inner.txt"]);

    h.get_by_label("Back").click();
    wait(&mut h, "going back", |a| tab(a).loc == Location::Dir(s.dir.clone()) && !tab(a).is_busy());
    assert_eq!(shown(h.state()), ["Sub", "alpha.txt", "beta.txt"]);

    h.get_by_label("Forward").click();
    wait(&mut h, "going forward", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());

    key(&mut h, Modifiers::ALT, Key::ArrowUp);
    wait(&mut h, "going up", |a| tab(a).loc == Location::Dir(s.dir.clone()) && !tab(a).is_busy());
    assert_eq!(selected_names(h.state()), ["Sub"], "the folder you came out of is selected");
}

#[test]
fn the_address_bar_goes_to_a_typed_path() {
    let s = scratch("addr");
    let mut h = open(&s.dir);
    key(&mut h, CTRL, Key::L);
    key(&mut h, CTRL, Key::A);
    type_text(&mut h, &s.dir.join("Sub").display().to_string());
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "the typed folder to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    assert_eq!(shown(h.state()), ["inner.txt"]);
}

#[test]
fn sidebar_home_opens_home() {
    let s = scratch("home");
    let mut h = open(&s.dir);
    h.get_by_role_and_label(Role::ListItem, "Home").click();
    wait(&mut h, "Home to open", |a| tab(a).loc == Location::Home && !tab(a).is_busy());
}

// ---------------------------------------------------------------- selection

#[test]
fn clicks_and_keys_select_items() {
    let s = scratch("select");
    let mut h = open(&s.dir);
    click_row(&mut h, "alpha.txt");
    assert_eq!(selected_names(h.state()), ["alpha.txt"]);
    h.get_by_label_contains("1 selected");

    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(selected_names(h.state()), ["beta.txt"]);
    key(&mut h, Modifiers::SHIFT, Key::ArrowUp);
    assert_eq!(selected_names(h.state()), ["alpha.txt", "beta.txt"]);

    h.get_by_role_and_label(Role::ListItem, "Sub").click_modifiers(CTRL);
    settle(&mut h);
    assert_eq!(selected_names(h.state()), ["Sub", "alpha.txt", "beta.txt"]);

    key(&mut h, Modifiers::NONE, Key::Home);
    assert_eq!(selected_names(h.state()), ["Sub"]);
    key(&mut h, CTRL, Key::A);
    assert_eq!(selected_names(h.state()).len(), 3);
    h.get_by_label_contains("3 selected");
}

#[test]
fn a_selection_box_selects_the_rows_it_covers() {
    let s = scratch("marquee");
    let mut h = open(&s.dir);
    // Start on the blank right part of the second row, end on the third:
    // the first row is outside the box and must stay unselected.
    let first = row_rect(&h, "alpha.txt");
    let last = row_rect(&h, "beta.txt");
    let from = egui::pos2(first.right() - 30.0, first.center().y);
    let to = egui::pos2(first.right() - 120.0, last.center().y);
    h.hover_at(from);
    h.drag_at(from);
    settle(&mut h);
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
        settle(&mut h);
    }
    h.drop_at(to);
    settle(&mut h);
    assert_eq!(selected_names(h.state()), ["alpha.txt", "beta.txt"]);
}

#[test]
fn shift_click_survives_a_list_that_got_shorter() {
    let s = scratch("shiftshrink");
    let mut h = open(&s.dir);
    click_row(&mut h, "beta.txt");
    // As after a delete or refresh that left the anchor past the end of the list.
    let active = h.state().active;
    h.state_mut().tabs[active].anchor = Some(99);
    h.get_by_role_and_label(Role::ListItem, "alpha.txt").click_modifiers(Modifiers::SHIFT);
    settle(&mut h);
    assert_eq!(selected_names(h.state()), ["alpha.txt"]);
}

#[test]
fn the_filter_drops_hidden_items_from_the_selection() {
    let s = scratch("filtersel");
    let mut h = open(&s.dir);
    key(&mut h, CTRL, Key::A);
    assert_eq!(selected_names(h.state()).len(), 3);
    key(&mut h, CTRL, Key::F);
    type_text(&mut h, "beta");
    assert_eq!(shown(h.state()), ["beta.txt"]);
    assert_eq!(selected_names(h.state()), ["beta.txt"], "Delete must not reach items the filter hides");
}

// ------------------------------------------------------------ file changes

#[test]
fn f2_renames_and_undo_and_redo_follow() {
    let s = scratch("rename");
    let mut h = open(&s.dir);
    click_row(&mut h, "alpha.txt");
    key(&mut h, Modifiers::NONE, Key::F2);
    assert!(tab(h.state()).renaming.is_some(), "F2 starts renaming");
    key(&mut h, CTRL, Key::A);
    type_text(&mut h, "gamma.txt");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "the rename", |_| s.dir.join("gamma.txt").exists());
    assert!(!s.dir.join("alpha.txt").exists());
    wait(&mut h, "the list to show it", |a| shown(a).contains(&"gamma.txt".to_string()));

    key(&mut h, CTRL, Key::Z);
    wait(&mut h, "undo", |_| s.dir.join("alpha.txt").exists() && !s.dir.join("gamma.txt").exists());
    wait(&mut h, "undo to finish", no_tasks_running);
    key(&mut h, CTRL, Key::Y);
    wait(&mut h, "redo", |_| s.dir.join("gamma.txt").exists() && !s.dir.join("alpha.txt").exists());
}

#[test]
fn rename_refuses_bad_names_and_esc_cancels() {
    let s = scratch("badname");
    let mut h = open(&s.dir);
    click_row(&mut h, "alpha.txt");
    key(&mut h, Modifiers::NONE, Key::F2);
    key(&mut h, CTRL, Key::A);
    type_text(&mut h, "a:b.txt");
    key(&mut h, Modifiers::NONE, Key::Enter);
    settle(&mut h);
    assert!(s.dir.join("alpha.txt").exists(), "an invalid name changes nothing");
    assert!(!h.state().status.is_empty(), "and says why");

    click_row(&mut h, "beta.txt");
    key(&mut h, Modifiers::NONE, Key::F2);
    type_text(&mut h, "zzz");
    key(&mut h, Modifiers::NONE, Key::Escape);
    settle(&mut h);
    assert!(tab(h.state()).renaming.is_none());
    assert!(s.dir.join("beta.txt").exists(), "Esc keeps the old name");
}

#[test]
fn ctrl_shift_n_makes_a_folder_ready_to_name() {
    let s = scratch("newfolder");
    let mut h = open(&s.dir);
    key(&mut h, CTRL_SHIFT, Key::N);
    wait(&mut h, "the new folder", |a| tab(a).renaming.is_some());
    assert!(s.dir.join("New folder").is_dir());
    key(&mut h, CTRL, Key::A);
    type_text(&mut h, "Made here");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "naming it", |_| s.dir.join("Made here").is_dir() && !s.dir.join("New folder").exists());
    // Naming a new folder is part of making it: one undo removes it (as in Explorer).
    key(&mut h, CTRL, Key::Z);
    wait(&mut h, "undo the new folder", |_| !s.dir.join("Made here").exists() && !s.dir.join("New folder").exists());
}

#[test]
fn copy_and_paste_into_a_folder_then_undo() {
    let s = scratch("copy");
    let mut h = open(&s.dir);
    click_row(&mut h, "beta.txt");
    key(&mut h, CTRL, Key::C);
    click_row(&mut h, "Sub");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "Sub to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    key(&mut h, CTRL, Key::V);
    wait(&mut h, "the copy", |a| s.dir.join("Sub").join("beta.txt").exists() && no_tasks_running(a));
    assert_eq!(fs::read_to_string(s.dir.join("Sub").join("beta.txt")).unwrap(), "beta beta beta");
    assert!(s.dir.join("beta.txt").exists(), "a copy leaves the original");
    wait(&mut h, "the list to show it", |a| shown(a).contains(&"beta.txt".to_string()));

    // Pasting again: the name is taken, so it asks; "Keep both" renames the new one.
    key(&mut h, CTRL, Key::V);
    wait(&mut h, "the question", |a| a.jobs.iter().any(|j| j.conflict.is_some()));
    settle_window(&mut h);
    // The answer buttons must be inside the window (they once fell below its bottom edge).
    let keep = h.get_by_label("Keep both").rect();
    assert!(keep.bottom() <= 700.0 && keep.top() >= 0.0, "Keep both is on screen: {keep:?}");
    h.get_by_label("Keep both").click();
    wait(&mut h, "the second copy", |a| s.dir.join("Sub").join("beta (2).txt").exists() && no_tasks_running(a));

    key(&mut h, CTRL, Key::Z);
    wait(&mut h, "undo of the second copy", |a| !s.dir.join("Sub").join("beta (2).txt").exists() && no_tasks_running(a));
    assert!(s.dir.join("Sub").join("beta.txt").exists(), "undo removes only the last copy");
}

#[test]
fn cancelling_a_task_that_is_asking_gives_the_keys_back() {
    let s = scratch("cancelask");
    let mut h = open(&s.dir);
    fs::write(s.dir.join("Sub").join("beta.txt"), "older").unwrap();
    click_row(&mut h, "beta.txt");
    key(&mut h, CTRL, Key::C);
    click_row(&mut h, "Sub");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "Sub to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    key(&mut h, CTRL, Key::V);
    wait(&mut h, "the question", |a| a.jobs.iter().any(|j| j.conflict.is_some()));

    // Cancel the task instead of answering (the Tasks panel's Cancel does this).
    for j in &h.state().jobs {
        j.job.cancel();
    }
    wait(&mut h, "the task to stop", no_tasks_running);
    assert!(h.state().jobs.iter().all(|j| j.conflict.is_none()), "no question is left open");
    assert_eq!(fs::read_to_string(s.dir.join("Sub").join("beta.txt")).unwrap(), "older", "nothing was replaced");
    assert!(h.query_by_label("Keep both").is_none(), "the question is gone");

    // The keyboard works again.
    key(&mut h, CTRL, Key::A);
    assert_eq!(selected_names(h.state()), ["beta.txt", "inner.txt"]);
}

#[test]
fn replace_swaps_in_the_new_file() {
    let s = scratch("replace");
    let mut h = open(&s.dir);
    fs::write(s.dir.join("Sub").join("beta.txt"), "older").unwrap();
    click_row(&mut h, "beta.txt");
    key(&mut h, CTRL, Key::C);
    click_row(&mut h, "Sub");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "Sub to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    key(&mut h, CTRL, Key::V);
    wait(&mut h, "the question", |a| a.jobs.iter().any(|j| j.conflict.is_some()));
    settle_window(&mut h);
    h.get_by_label("Replace").click();
    wait(&mut h, "the replace", |a| {
        no_tasks_running(a) && fs::read_to_string(s.dir.join("Sub").join("beta.txt")).is_ok_and(|t| t == "beta beta beta")
    });
    let mut names: Vec<_> = fs::read_dir(s.dir.join("Sub")).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["beta.txt", "inner.txt"], "no spare copy is left beside it");
    assert!(s.dir.join("beta.txt").exists());
}

#[test]
fn cut_and_paste_moves_and_undo_moves_back() {
    let s = scratch("cut");
    let mut h = open(&s.dir);
    click_row(&mut h, "alpha.txt");
    key(&mut h, CTRL, Key::X);
    assert!(h.state().clipboard.as_ref().is_some_and(|c| c.cut));
    click_row(&mut h, "Sub");
    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "Sub to open", |a| tab(a).loc == Location::Dir(s.dir.join("Sub")) && !tab(a).is_busy());
    key(&mut h, CTRL, Key::V);
    wait(&mut h, "the move", |a| s.dir.join("Sub").join("alpha.txt").exists() && no_tasks_running(a));
    assert!(!s.dir.join("alpha.txt").exists());
    assert!(h.state().clipboard.is_none(), "a cut is pasted once");

    key(&mut h, CTRL, Key::Z);
    wait(&mut h, "the move back", |a| s.dir.join("alpha.txt").exists() && no_tasks_running(a));
    assert!(!s.dir.join("Sub").join("alpha.txt").exists());
}

#[test]
fn delete_asks_first_and_undo_restores_from_the_recycle_bin() {
    let s = scratch("delete");
    let mut h = open(&s.dir);
    click_row(&mut h, "alpha.txt");
    key(&mut h, Modifiers::NONE, Key::Delete);
    assert!(h.state().confirm_delete.is_some(), "Delete asks first");

    // Cancel keeps it.
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert!(h.state().confirm_delete.is_none());
    assert!(s.dir.join("alpha.txt").exists());

    key(&mut h, Modifiers::NONE, Key::Delete);
    // The dialog's Delete (the command bar has a Delete button too; the dialog is drawn last).
    h.get_all_by_role_and_label(Role::Button, "Delete").last().unwrap().click();
    wait(&mut h, "the delete", |a| !s.dir.join("alpha.txt").exists() && no_tasks_running(a));
    wait(&mut h, "the list to drop it", |a| !shown(a).contains(&"alpha.txt".to_string()));

    key(&mut h, CTRL, Key::Z);
    wait(&mut h, "the restore", |a| s.dir.join("alpha.txt").exists() && no_tasks_running(a));
    assert_eq!(fs::read_to_string(s.dir.join("alpha.txt")).unwrap(), "alpha");
}

#[test]
fn dragging_a_file_onto_a_folder_moves_it_and_ctrl_copies() {
    let s = scratch("drag");
    let mut h = open(&s.dir);
    let drag = |h: &mut Harness<'_, App>, from_name: &str, to_name: &str, modifiers: Modifiers| {
        let from = row_rect(h, from_name);
        let to = row_rect(h, to_name);
        // Start on the item's name (a drag from the blank part draws a selection box).
        let start = egui::pos2(from.left() + 50.0, from.center().y);
        let end = egui::pos2(to.left() + 50.0, to.center().y);
        h.hover_at(start);
        h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers });
        settle(h);
        for k in 1..=8 {
            h.hover_at(start + (end - start) * (k as f32 / 8.0));
            settle(h);
        }
        h.event(Event::ModifiersChanged(modifiers));
        h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers });
        settle(h);
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        settle(h);
    };
    drag(&mut h, "alpha.txt", "Sub", Modifiers::NONE);
    wait(&mut h, "the move by dragging", |a| s.dir.join("Sub").join("alpha.txt").exists() && no_tasks_running(a));
    assert!(!s.dir.join("alpha.txt").exists(), "dragging moves");
    wait(&mut h, "the list to update", |a| !shown(a).contains(&"alpha.txt".to_string()));

    drag(&mut h, "beta.txt", "Sub", CTRL);
    wait(&mut h, "the copy by Ctrl+dragging", |a| s.dir.join("Sub").join("beta.txt").exists() && no_tasks_running(a));
    assert!(s.dir.join("beta.txt").exists(), "Ctrl+drag copies");
}

// --------------------------------------------------------------------- tabs

#[test]
fn tabs_open_close_and_reopen() {
    let s = scratch("tabs");
    let mut h = open(&s.dir);
    key(&mut h, CTRL, Key::T);
    assert_eq!(h.state().tabs.len(), 2);
    assert_eq!(tab(h.state()).loc, Location::Home, "a new tab opens on Home");
    key(&mut h, CTRL, Key::Tab);
    assert_eq!(h.state().active, 0);
    key(&mut h, CTRL, Key::W);
    assert_eq!(h.state().tabs.len(), 1);
    key(&mut h, CTRL_SHIFT, Key::T);
    assert_eq!(h.state().tabs.len(), 2);
    assert!(h.state().tabs.iter().any(|t| t.loc == Location::Dir(s.dir.clone())), "the closed tab comes back");

    // The tab's own close button.
    let title = fm_core::entry::display_name(&s.dir);
    h.get_by_label(&format!("Close {title}")).click();
    settle(&mut h);
    assert_eq!(h.state().tabs.len(), 1);
}

#[test]
fn middle_click_opens_a_folder_in_a_new_tab() {
    let s = scratch("middle");
    let mut h = open(&s.dir);
    let r = row_rect(&h, "Sub");
    click_at(&mut h, r.center(), PointerButton::Middle);
    assert_eq!(h.state().tabs.len(), 2);
    assert!(h.state().tabs.iter().any(|t| t.loc == Location::Dir(s.dir.join("Sub"))));
}

// ------------------------------------------------------- filter and search

#[test]
fn the_filter_narrows_the_list_and_enter_searches_subfolders() {
    let s = scratch("filter");
    let mut h = open(&s.dir);
    key(&mut h, CTRL, Key::F);
    type_text(&mut h, "beta");
    assert_eq!(shown(h.state()), ["beta.txt"]);
    key(&mut h, CTRL, Key::A);
    type_text(&mut h, "inner");
    assert!(shown(h.state()).is_empty(), "the filter only looks at this folder");
    h.get_by_label("No items match the filter.");

    key(&mut h, Modifiers::NONE, Key::Enter);
    wait(&mut h, "the search", |a| matches!(tab(a).loc, Location::Search { .. }) && !tab(a).is_busy());
    assert_eq!(shown(h.state()), ["inner.txt"]);
    assert!(tab(h.state()).search_note.as_deref().is_some_and(|n| n.starts_with("1 result")));
}

// ---------------------------------------------------------- sorting & views

#[test]
fn column_headers_sort_and_reverse() {
    let s = scratch("sort");
    let mut h = open(&s.dir);
    h.get_by_label("Sort by Size").click();
    settle(&mut h);
    assert_eq!(shown(h.state()), ["Sub", "alpha.txt", "beta.txt"], "small to big, folders first");
    h.get_by_label("Sort by Size").click();
    settle(&mut h);
    assert_eq!(shown(h.state()), ["Sub", "beta.txt", "alpha.txt"], "big to small, folders still first");
    h.get_by_label("Sort by Name").click();
    settle(&mut h);
    assert_eq!(shown(h.state()), ["Sub", "alpha.txt", "beta.txt"]);
}

#[test]
fn view_buttons_switch_grid_preview_and_sidebar() {
    let s = scratch("views");
    let mut h = open(&s.dir);
    h.get_by_label("Grid view").click();
    settle(&mut h);
    assert_eq!(h.state().settings.view, ViewMode::Grid);
    h.get_by_role_and_label(Role::ListItem, "alpha.txt"); // items still listed in the grid
    h.get_by_label("Details view").click();
    settle(&mut h);
    assert_eq!(h.state().settings.view, ViewMode::Details);

    click_row(&mut h, "alpha.txt");
    h.get_by_label("Preview pane").click();
    wait(&mut h, "the text preview", |a| matches!(&a.preview, Some((p, PreviewState::Ready(_))) if p.ends_with("alpha.txt")));
    assert!(h.state().settings.preview_pane);

    h.get_by_label("Sidebar").click();
    settle(&mut h);
    assert!(!h.state().settings.show_sidebar);
    assert!(h.query_by_role_and_label(Role::ListItem, "Settings").is_none(), "the sidebar is hidden");
    h.get_by_label("Sidebar").click();
    settle(&mut h);
    assert!(h.state().settings.show_sidebar);
}

#[test]
fn settings_window_changes_options_and_closes_with_its_button() {
    let s = scratch("settings");
    fs::write(s.dir.join(".secret"), "x").unwrap();
    #[cfg(windows)]
    {
        let ok = std::process::Command::new("attrib").arg("+h").arg(s.dir.join(".secret")).status().unwrap();
        assert!(ok.success());
    }
    let mut h = open(&s.dir);
    assert!(!shown(h.state()).contains(&".secret".to_string()), "hidden items are hidden by default");

    h.get_by_role_and_label(Role::ListItem, "Settings").click();
    settle_window(&mut h);
    assert!(h.state().settings_open);
    h.get_by_label("Hidden items").click();
    wait(&mut h, "hidden items to show", |a| shown(a).contains(&".secret".to_string()));
    settle_window(&mut h);
    h.get_by_label("File name extensions").click();
    settle(&mut h);
    assert!(!h.state().settings.show_extensions);
    h.get_by_role_and_label(Role::ListItem, "alpha"); // shown without ".txt"

    h.get_by_label("Close").click();
    settle(&mut h);
    assert!(!h.state().settings_open, "the close button closes Settings");

    // The choices were saved to (the test's) settings file.
    let saved = fs::read_to_string(&s.settings).unwrap();
    assert!(saved.contains("\"show_hidden\": true") || saved.contains("\"show_hidden\":true"), "{saved}");
}

// ---------------------------------------------------- menus, panes, preview

#[test]
fn right_click_menus_for_items_and_for_the_folder() {
    let s = scratch("menu");
    let mut h = open(&s.dir);
    let r = row_rect(&h, "alpha.txt");

    // On the name: the item's menu.
    click_at(&mut h, egui::pos2(r.left() + 50.0, r.center().y), PointerButton::Secondary);
    assert!(matches!(h.state().menu, Some((_, MenuCtx::Items { .. }))), "the file's menu");
    assert_eq!(selected_names(h.state()), ["alpha.txt"]);
    h.get_by_label("Copy path");
    // Windows' commands come in on the helper thread; the short list ends with "Show more options".
    wait(&mut h, "Windows' commands", |_| true);
    let start = Instant::now();
    while h.query_by_label_contains("Show more options").is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "Windows' commands never arrived");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.get_by_label("Open");
    h.get_by_label_contains("Show more options").click();
    settle(&mut h);
    assert!(h.state().menu.is_some(), "Show more options keeps the menu open");
    h.get_by_label("Create shortcut"); // one of the commands only in the full list
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().menu.is_none(), "Esc closes the menu");

    // On the blank part of a selected row: still the menu for the selection.
    assert_eq!(selected_names(h.state()), ["alpha.txt"]);
    click_at(&mut h, egui::pos2(r.right() - 40.0, r.center().y), PointerButton::Secondary);
    assert!(matches!(h.state().menu, Some((_, MenuCtx::Items { .. }))), "the selection's menu");
    assert_eq!(selected_names(h.state()), ["alpha.txt"], "the selection is kept");
    key(&mut h, Modifiers::NONE, Key::Escape);

    // On the blank part of a row that isn't selected: the folder's own menu
    // (a full folder has no empty space).
    let other = row_rect(&h, "beta.txt");
    click_at(&mut h, egui::pos2(other.right() - 40.0, other.center().y), PointerButton::Secondary);
    assert!(matches!(h.state().menu, Some((_, MenuCtx::Folder { .. }))), "the folder's menu");
    assert!(selected_names(h.state()).is_empty());
    h.get_by_label("Open in Windows Explorer");
    key(&mut h, Modifiers::NONE, Key::Escape);

    // On a column header: the folder's menu too.
    let hdr = h.get_by_label("Sort by Name").rect();
    click_at(&mut h, hdr.center(), PointerButton::Secondary);
    assert!(matches!(h.state().menu, Some((_, MenuCtx::Folder { .. }))));
    key(&mut h, Modifiers::NONE, Key::Escape);
}

#[test]
fn right_click_menu_quick_buttons_act_on_the_item() {
    let s = scratch("menuquick");
    let mut h = open(&s.dir);
    let r = row_rect(&h, "alpha.txt");
    click_at(&mut h, egui::pos2(r.left() + 50.0, r.center().y), PointerButton::Secondary);
    // The quick row's Rename (the command bar has one too: take the one in the menu, last drawn).
    let renames = h.get_all_by_label("Rename").collect::<Vec<_>>();
    assert_eq!(renames.len(), 2, "one Rename in the command bar and one in the menu");
    renames.last().expect("a Rename button").click();
    settle(&mut h);
    assert!(h.state().menu.is_none(), "a command closes the menu");
    assert!(tab(h.state()).renaming.is_some(), "Rename from the menu starts renaming");
    key(&mut h, Modifiers::NONE, Key::Escape);
}

#[test]
fn properties_and_quick_look_open_and_close() {
    let s = scratch("props");
    let mut h = open(&s.dir);
    click_row(&mut h, "beta.txt");
    key(&mut h, Modifiers::ALT, Key::Enter);
    assert!(h.state().props.is_some(), "Alt+Enter opens Properties");
    wait(&mut h, "the details", |_| true);
    h.get_all_by_label("Close").last().unwrap().click();
    settle(&mut h);
    assert!(h.state().props.is_none(), "its close button closes it");

    key(&mut h, Modifiers::NONE, Key::Space);
    assert!(h.state().quick_look, "Space opens quick look");
    wait(&mut h, "the preview", |a| matches!(&a.preview, Some((_, PreviewState::Ready(_)))));
    key(&mut h, Modifiers::NONE, Key::Space);
    assert!(!h.state().quick_look, "Space closes it again");
}

#[test]
fn refresh_shows_files_made_outside_the_app() {
    let s = scratch("refresh");
    let mut h = open(&s.dir);
    fs::write(s.dir.join("made outside.txt"), "x").unwrap();
    key(&mut h, Modifiers::NONE, Key::F5);
    wait(&mut h, "the refresh", |a| shown(a).contains(&"made outside.txt".to_string()));
}

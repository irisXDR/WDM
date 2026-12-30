//  WDM - Web Download Manager, an open sourced
//  multi platform Download Manager written in RUST
//
//  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
//
//  This file is part of WDM.
//
//  WDM is free software: you can redistribute it and/or modify
//  it under the terms of the GNU Affero General Public License v3.0 as published
//  by the Free Software Foundation, either version 3 of the License, or
//  (at your option) any later version.
//
//  WDM is distributed in the hope that it will be useful,
//  but WITHOUT ANY WARRANTY; without even the implied warranty of
//  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//  GNU Affero General Public License v3.0 for more details.
//
//  WDM is inspired from IDM
//
//  You should have received a copy of the GNU Affero General Public License v3.0
//  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

//! The Site Grabber in the core: saved and recent projects, templates,
//! starting runs, "Add checked files to WDM main list and to download
//! queue", and scheduled windowless projects (D284) with their "when
//! done" actions.

use std::path::PathBuf;

use super::{AddMeta, AppCore};
use crate::grabber::crawl::{GrabRun, RunOpts};
use crate::grabber::{
    self, FileStatus, GrabAction, GrabProject, GrabSchedule, GrabTemplate, TEMPLATES,
};
use crate::util;

/// Recent Projects keeps this many names.
pub const MAX_RECENT: usize = 8;

/// Wizard edits own the configuration even when an earlier crawl still
/// owns the results.
pub fn project_snapshot(edited: &GrabProject, run: Option<&GrabRun>) -> GrabProject {
    match run {
        Some(run) => edited.with_results(run.results()),
        None => edited.clone(),
    }
}

/// Scheduled runs without a window.
#[derive(Default)]
pub struct GrabBg {
    runs: Vec<BgRun>,
    checked_at: u64,
}

impl GrabBg {
    pub(super) fn next_check_delay(&self, now: u64, has_projects: bool) -> std::time::Duration {
        let seconds = if !self.runs.is_empty() {
            1
        } else if has_projects {
            self.checked_at
                .saturating_add(15)
                .saturating_sub(now)
                .min(15)
        } else {
            return std::time::Duration::MAX;
        };
        std::time::Duration::from_secs(seconds)
    }
}

struct BgRun {
    name: String,
    run: GrabRun,
    schedule: GrabSchedule,
}

impl AppCore {
    /// What a run needs from the settings and the engine.
    pub fn grab_run_opts(&self) -> RunOpts {
        let g = &self.settings.grabber;
        RunOpts {
            explore_n: g.explore_n.clamp(1, 10) as usize,
            download_n: g.download_n.clamp(1, 10) as usize,
            advanced: g.advanced,
            include_filters: g.include_filters.clone(),
            exclude_filters: g.exclude_filters.clone(),
            cats: self.settings.categories.clone(),
            download_dir: self.settings.download_dir.clone(),
            proxy: self.engine.proxy.clone(),
            user_agent: self.settings.user_agent.clone(),
            max_pages: 20_000,
            max_files: 200_000,
        }
    }

    fn refresh_grab_tree(&mut self) {
        self.grab_project_counts = self
            .grab_projects()
            .into_iter()
            .map(|p| (p.name, p.results.listed().count()))
            .collect();
        self.emit(super::Effect::TreeChanged);
    }

    pub fn grab_projects(&self) -> Vec<GrabProject> {
        self.persist.load_grab_projects()
    }

    pub fn grab_name_taken(&self, name: &str) -> bool {
        let n = name.trim();
        self.grab_projects()
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(n))
    }

    /// A new project named `project_N` (the first free N).
    pub fn grab_new_project(&self, start: &str) -> GrabProject {
        let taken: Vec<String> = self
            .grab_projects()
            .into_iter()
            .map(|p| p.name.to_lowercase())
            .collect();
        let n = (1..)
            .find(|n| !taken.contains(&format!("project_{n}")))
            .unwrap_or(1);
        GrabProject::new(&format!("project_{n}"), start)
    }

    /// Project -> Save (results included).
    pub fn grab_save_project(&mut self, p: &mut GrabProject) -> Result<(), String> {
        if p.name.trim().is_empty() {
            return Err("Please select the project name!".into());
        }
        p.name = p.name.trim().to_string();
        p.saved_at = util::now_ts();
        self.persist.save_grab_project(p)?;
        self.refresh_grab_tree();
        self.grab_push_recent(&p.name.clone());
        Ok(())
    }

    /// Project -> Load / Recent Projects.
    pub fn grab_load_project(&mut self, name: &str) -> Option<GrabProject> {
        let p = self
            .grab_projects()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name.trim()))?;
        self.grab_push_recent(&p.name.clone());
        Some(p)
    }

    pub fn grab_delete_project(&mut self, name: &str) -> Result<(), String> {
        self.persist.delete_grab_project(name)?;
        self.refresh_grab_tree();
        self.settings
            .grabber
            .recent
            .retain(|r| !r.eq_ignore_ascii_case(name));
        self.save_state();
        Ok(())
    }

    pub fn grab_rename_project(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = new.trim();
        if new.is_empty() {
            return Err("Please select the project name!".into());
        }
        if !new.eq_ignore_ascii_case(old) && self.grab_name_taken(new) {
            return Err(format!(
                "The project with \"{new}\" name already exists. Please select another name."
            ));
        }
        let Some(mut p) = self
            .grab_projects()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(old))
        else {
            return Err(format!("There is no \"{old}\" project."));
        };
        p.name = new.to_string();
        self.persist.save_grab_project(&p)?;
        if !new.eq_ignore_ascii_case(old) {
            self.persist.delete_grab_project(old)?;
        }
        self.refresh_grab_tree();
        for r in self.settings.grabber.recent.iter_mut() {
            if r.eq_ignore_ascii_case(old) {
                *r = new.to_string();
            }
        }
        self.save_state();
        Ok(())
    }

    fn grab_push_recent(&mut self, name: &str) {
        let r = &mut self.settings.grabber.recent;
        r.retain(|x| !x.eq_ignore_ascii_case(name));
        r.insert(0, name.to_string());
        r.truncate(MAX_RECENT);
        self.save_state();
    }

    /// The wizard lists built-in templates before user templates.
    pub fn grab_template_names(&self) -> Vec<String> {
        TEMPLATES
            .iter()
            .map(|s| s.to_string())
            .chain(
                self.settings
                    .grabber
                    .templates
                    .iter()
                    .map(|t| t.name.clone()),
            )
            .collect()
    }

    pub fn grab_apply_template(&self, p: &mut GrabProject, idx: usize) {
        if idx < TEMPLATES.len() {
            grabber::apply_template(p, idx, &self.settings.download_dir);
        } else if let Some(t) = self.settings.grabber.templates.get(idx - TEMPLATES.len()) {
            grabber::apply_custom_template(p, t, idx);
        }
    }

    pub fn grab_template_exists(&self, name: &str) -> bool {
        self.settings
            .grabber
            .templates
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Project -> "Save current settings as a template" (an existing user
    /// template of that name is replaced; the dialog asks first).
    pub fn grab_save_template(&mut self, name: &str, p: &GrabProject) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Please enter a name for the grabber template".into());
        }
        if grabber::template_reserved(name) {
            return Err(
                "This name is reserved. Please select another name for your template.".into(),
            );
        }
        let t = GrabTemplate {
            name: name.to_string(),
            settings: p.settings_only(),
        };
        let list = &mut self.settings.grabber.templates;
        match list.iter_mut().find(|x| x.name.eq_ignore_ascii_case(name)) {
            Some(x) => *x = t,
            None => list.push(t),
        }
        self.save_state();
        Ok(())
    }

    pub fn grab_start(&self, p: GrabProject, action: GrabAction) -> GrabRun {
        GrabRun::start(p, self.grab_run_opts(), action)
    }

    /// A loaded project, not running.
    pub fn grab_open(&self, p: GrabProject) -> GrabRun {
        GrabRun::idle(p, self.grab_run_opts())
    }

    /// "Add checked files to WDM main list and to download queue": files
    /// `idx` go to the main list in the Main queue, saved where Step 2
    /// says, described by their link text (D262 option). Returns the count.
    pub fn grab_add_to_main(&mut self, p: &GrabProject, idx: &[usize]) -> usize {
        let desc_on = self.settings.grabber.link_text_desc;
        let cats = self.settings.categories.clone();
        let dl = self.settings.download_dir.clone();
        let rows: Vec<(String, Option<String>, Option<PathBuf>, Option<String>)> = idx
            .iter()
            .filter_map(|&i| p.results.files.get(i))
            .filter(|f| f.listed())
            .map(|f| {
                let referer = f
                    .page
                    .and_then(|pg| p.results.pages.get(pg))
                    .map(|pg| pg.url.clone())
                    .or_else(|| Some(p.start.clone()));
                let dir = grabber::save_path(&p.save, &f.url, &cats, &dl)
                    .parent()
                    .map(|d| d.to_path_buf());
                let desc = (desc_on && !f.link_text.is_empty()).then(|| f.link_text.clone());
                (f.url.clone(), referer, dir, desc)
            })
            .collect();
        let ids: Vec<u64> = self.batch_saves(|c| {
            rows.into_iter()
                .map(|(url, referer, dir, desc)| {
                    let id = c.add_download_ex(
                        &url,
                        referer,
                        false,
                        None,
                        dir,
                        desc,
                        true,
                        None,
                        AddMeta::default(),
                    );
                    if id != 0 {
                        c.assign_queue(&[id], 1);
                    }
                    id
                })
                .filter(|id| *id != 0)
                .collect()
        });
        ids.len()
    }

    /// Closing the grabber: with "Add checked files ... on closing", the
    /// checked files not yet downloaded go to the list.
    pub fn grab_close(&mut self, p: &GrabProject) -> usize {
        if !p.save.add_on_close {
            return 0;
        }
        let idx: Vec<usize> = p
            .results
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.checked && f.listed() && f.status != FileStatus::Complete)
            .map(|(i, _)| i)
            .collect();
        self.grab_add_to_main(p, &idx)
    }

    /// Names of scheduled projects running without a window.
    pub fn grab_bg_running(&self) -> Vec<String> {
        self.grab_bg.runs.iter().map(|b| b.name.clone()).collect()
    }

    /// Scheduled projects: start the due ones (checked every 15 s), stop
    /// at "Stop download at", and when a run ends save its results and do
    /// the "when done" actions.
    pub fn grab_tick_at(&mut self, now: u64) {
        let off = self.platform.local_offset_secs(now);
        let (dow, tod) = util::local_dow_tod_with(off, now);
        let tod_of = |t: u64| util::local_dow_tod_with(off, t).1;
        for b in &self.grab_bg.runs {
            if grabber::schedule_stop_due(&b.schedule, tod, tod_of) {
                b.run.stop_exploring();
                b.run.stop_downloading();
            }
        }
        let (done, running): (Vec<BgRun>, Vec<BgRun>) = std::mem::take(&mut self.grab_bg.runs)
            .into_iter()
            .partition(|b| !b.run.is_busy());
        self.grab_bg.runs = running;
        for b in done {
            let mut p = b.run.project();
            // Keep the schedule as stored (its last_run moved on start).
            if let Some(saved) = self.grab_projects().into_iter().find(|x| x.name == p.name) {
                p.schedule = saved.schedule;
            }
            p.saved_at = util::now_ts();
            if self.persist.save_grab_project(&p).is_ok() {
                self.refresh_grab_tree();
            }
            let s = b.schedule;
            if let Some(f) = s.open_file.as_deref().filter(|f| !f.trim().is_empty()) {
                self.platform.open_path(&PathBuf::from(f));
            }
            if s.shutdown_when_done {
                self.request_power(
                    super::notices::PowerOrigin::Grabber,
                    s.power_action,
                    s.force,
                    s.exit_when_done,
                );
                continue;
            }
            if s.exit_when_done {
                self.exit();
                return;
            }
        }
        if now < self.grab_bg.checked_at + 15 {
            return;
        }
        self.grab_bg.checked_at = now;
        let running = self.grab_bg_running();
        for mut p in self.grab_projects() {
            if !p.schedule.enabled || running.iter().any(|r| r.eq_ignore_ascii_case(&p.name)) {
                continue;
            }
            if grabber::schedule_due(&mut p.schedule, now, dow, tod, tod_of) {
                let _ = self.persist.save_grab_project(&p);
                let action = p.schedule.action;
                let schedule = p.schedule.clone();
                let name = p.name.clone();
                let run = self.grab_start(p, action);
                self.grab_bg.runs.push(BgRun {
                    name,
                    run,
                    schedule,
                });
            }
        }
    }
}

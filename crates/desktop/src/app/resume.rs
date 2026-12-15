//! 기존 코드 대신 설계 폴더를 고른 경우. 서버의 분석 이력은 폴더가 아니라 프로젝트에 속한다.
use std::path::Path;

use feedev_core::{CreateProject, ProjectFolder};
use gpui_kit::{App, Context, Window};

use super::{LegacyKind, MainView, Page, RebuildWizard, WizardStep, wizard_problem, wizard_step_for_error};
use crate::{client::{self, Api}, ui};

#[derive(Debug, PartialEq)]
pub(super) enum FolderUse {
    Code,
    Registered(Vec<ProjectFolder>),
    Design { work: bool, versions: usize },
}

enum Resume {
    Open(String),
    Attach(CreateProject),
}

pub(super) fn saved_design(dir: &Path) -> Option<FolderUse> {
    let work = dir.join("design/model.json").is_file();
    let versions = if dir.join("versions").is_dir() { feedev_core::design::version::manifests(dir).len() } else { 0 };
    (work || versions > 0).then_some(FolderUse::Design { work, versions })
}

fn same_folder(root: &Path, other: &str) -> bool {
    let path = Path::new(other);
    path == root || (path.is_absolute() && path.canonicalize().is_ok_and(|p| p == root))
}

fn identify(dir: &Path, projects: Vec<ProjectFolder>) -> client::Res<FolderUse> {
    let root = dir.canonicalize().map_err(|e| format!("폴더를 확인할 수 없습니다. {e}"))?;
    // 첫 분석 직후에는 아직 작업본이 없어도 원래 프로젝트에 분석 기록이 남아 있다.
    let linked: Vec<_> = projects.into_iter().filter(|p| same_folder(&root, &p.root_path)).collect();
    if !linked.is_empty() {
        return Ok(FolderUse::Registered(linked));
    }
    Ok(saved_design(&root).unwrap_or(FolderUse::Code))
}

fn inspect(api: &Api, path: &str) -> client::Res<FolderUse> {
    let dir = Path::new(path);
    if !dir.is_dir() {
        // 입력 도중의 불완전한 경로는 [다음]을 누를 때 기존 경로 검사에서 안내한다.
        return Ok(FolderUse::Code);
    }
    identify(dir, api.project_folders()?)
}

impl RebuildWizard {
    pub(super) fn needs_folder_check(&self, cx: &App) -> bool {
        self.step == WizardStep::Legacy && self.legacy == LegacyKind::Folder && Path::new(self.folder.read(cx).value().trim()).is_absolute()
    }

    pub(super) fn folder_result(&self, cx: &App) -> Option<&client::Res<FolderUse>> {
        let current = self.folder.read(cx).value();
        self.folder_checked.as_ref().filter(|(path, _)| path == current.trim()).map(|(_, result)| result)
    }
}

impl MainView {
    /// 경로를 붙여 넣거나 선택할 때 한 번에 한 경로만 확인한다. 그 사이 바뀐 입력은 끝나는 대로 확인한다.
    pub(super) fn check_resume_folder(&mut self, cx: &mut Context<Self>) {
        let Some(w) = &mut self.wizard else { return };
        if !self.api.is_local() || !w.needs_folder_check(cx) || w.folder_checking || w.folder_result(cx).is_some() {
            return;
        }
        let path = w.folder.read(cx).value().trim().to_string();
        let seq = w.seq;
        w.folder_checking = true;
        let api = self.api.clone();
        let input = path.clone();
        ui::run(cx, move || inspect(&api, &input), move |this, result, cx| {
            let Some(w) = this.wizard.as_mut().filter(|w| w.seq == seq) else { return };
            w.folder_checking = false;
            w.folder_checked = Some((path, result));
            this.check_resume_folder(cx);
        });
    }

    /// 등록한 폴더는 원래 프로젝트를 연다. 미등록 설계만 확인 후 새 프로젝트에 연결한다.
    /// 양쪽 모두 AS-IS 경로와 첫 분석은 건드리지 않는다.
    pub(super) fn resume_folder(&mut self, slug: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.api.is_local() || self.password_gate("project", window, cx) {
            return;
        }
        let Some(w) = &mut self.wizard else { return };
        if !w.needs_folder_check(cx) {
            return;
        }
        let path = w.folder.read(cx).value().trim().to_string();
        let action = match (w.folder_result(cx), slug) {
            (Some(Ok(FolderUse::Registered(projects))), Some(slug)) if projects.iter().any(|p| p.slug == slug) => Resume::Open(slug),
            (Some(Ok(FolderUse::Design { .. })), None) => {
                let v = w.values(cx);
                if let Some(problem) = wizard_problem(WizardStep::Name, &v, true) {
                    w.step = WizardStep::Name;
                    w.problem = Some(problem);
                    return cx.notify();
                }
                Resume::Attach(CreateProject { name: v.name, slug: v.slug, root_path: path.clone(), description: String::new() })
            }
            _ => return,
        };
        let seq = w.seq;
        w.problem = None;
        self.busy = true;
        self.error = None;
        let api = self.api.clone();
        ui::run_in(
            window,
            cx,
            move || {
                let changed = "폴더 연결이 바뀌었습니다. 다시 확인하고 열어 주세요.";
                let slug = match action {
                    Resume::Open(slug) => slug,
                    Resume::Attach(body) => {
                        // 확인하는 사이 다른 창에서 등록했거나 설계 파일을 옮겼다면 새로 만들지 않는다.
                        if !matches!(inspect(&api, &path)?, FolderUse::Design { .. }) {
                            return Err(changed.into());
                        }
                        api.create_project(&body)?.slug
                    }
                };
                let project = api.project(&slug)?;
                let root = Path::new(&path).canonicalize().map_err(|e| format!("폴더를 확인할 수 없습니다. {e}"))?;
                if project.design_source != "folder" || !project.root_path.as_deref().is_some_and(|other| same_folder(&root, other)) {
                    return Err(changed.into());
                }
                Ok(project)
            },
            move |this, result, window, cx| {
                this.busy = false;
                this.reload_me(cx);
                let Some(w) = this.wizard.as_mut().filter(|w| w.seq == seq) else { return };
                match result {
                    Ok(project) => {
                        this.wizard = None;
                        if matches!(this.page, Page::Projects) && this.project.is_none() {
                            this.project = Some(project);
                            this.open_menu("overview", window, cx);
                        } else {
                            this.notice = Some(format!("프로젝트 목록에서 ‘{}’ 프로젝트를 열 수 있습니다.", project.summary.name));
                        }
                    }
                    Err(err) => {
                        w.folder_checked = None;
                        if wizard_step_for_error(&err) == WizardStep::Name {
                            w.step = WizardStep::Name;
                        }
                        w.problem = Some(err);
                        this.check_resume_folder(cx);
                    }
                }
            },
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{FolderUse, ProjectFolder, identify};
    use super::super::{legacy_folder_problem, tests::temp_dir};
    use std::{fs, path::Path};

    fn project(dir: &Path, slug: &str) -> ProjectFolder {
        ProjectFolder { slug: slug.into(), name: "주문 관리".into(), root_path: dir.to_string_lossy().into_owned(), archived: false, analysis_count: Some(4) }
    }

    #[test]
    fn registered_folders_resume_even_before_writing_a_draft() {
        let root = temp_dir("resume-registered");
        let dir = root.join("orders");
        fs::create_dir(&dir).unwrap();
        let p = project(&dir, "orders");
        let archived = ProjectFolder { archived: true, analysis_count: Some(1), ..project(&dir, "old") };
        let projects = vec![p.clone(), project(&root, "parent"), archived.clone()];
        let expected = FolderUse::Registered(vec![p, archived]);
        assert_eq!(identify(&dir, projects.clone()).unwrap(), expected);
        fs::create_dir(dir.join("design")).unwrap();
        fs::write(dir.join("design/model.json"), "{}").unwrap();
        assert_eq!(identify(&dir, projects.clone()).unwrap(), expected);
        #[cfg(unix)]
        {
            let alias = root.join("shortcut");
            std::os::unix::fs::symlink(&dir, &alias).unwrap();
            assert_eq!(identify(&alias, projects).unwrap(), expected);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_work_or_saved_versions_are_never_analyzed_as_code() {
        let root = temp_dir("resume-unregistered");
        let path = root.to_str().unwrap();
        let model = root.join("design/model.json");
        fs::create_dir(root.join("design")).unwrap();
        fs::write(&model, r#"{"meta":{"project":"주문 관리"}}"#).unwrap();
        assert_eq!(identify(&root, vec![]).unwrap(), FolderUse::Design { work: true, versions: 0 });
        assert!(legacy_folder_problem(path, false).unwrap().contains("팀 서버"));
        fs::create_dir_all(root.join("versions/v0.1")).unwrap();
        fs::write(root.join("versions/v0.1/manifest.json"), r#"{"id":"v0.1"}"#).unwrap();
        fs::create_dir_all(root.join("versions/bad")).unwrap();
        fs::write(root.join("versions/bad/manifest.json"), "broken").unwrap();
        assert_eq!(identify(&root, vec![]).unwrap(), FolderUse::Design { work: true, versions: 1 });
        assert!(legacy_folder_problem(path, true).is_some());
        assert_eq!(fs::read_to_string(&model).unwrap(), r#"{"meta":{"project":"주문 관리"}}"#);
        fs::remove_dir_all(root.join("design")).unwrap();
        assert_eq!(identify(&root, vec![]).unwrap(), FolderUse::Design { work: false, versions: 1 });
        assert!(legacy_folder_problem(path, true).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unrelated_code_does_not_match_a_project_with_the_same_folder_name() {
        let root = temp_dir("resume-code");
        let code = root.join("source/orders");
        fs::create_dir_all(&code).unwrap();
        fs::create_dir(root.join("orders")).unwrap();
        fs::write(code.join("pom.xml"), "<project/>").unwrap();
        assert_eq!(identify(&code, vec![project(&root.join("orders"), "orders")]).unwrap(), FolderUse::Code);
        assert_eq!(legacy_folder_problem(code.to_str().unwrap(), true), None);
        fs::remove_dir_all(root).unwrap();
    }
}

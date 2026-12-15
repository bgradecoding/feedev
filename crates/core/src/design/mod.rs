//! 설계 원본을 다루는 도구: 검사, 버전 만들기와 되돌리기, 설계 문서 뽑기, 구성도·HTML 내보내기, 브라우저 검증, 독립 리뷰 관문.
//! 기존 도구(`tools/check.mjs`, `tools/version.mjs`, `tools/docs.mjs`, `tools/figures.mjs`, `tools/review.mjs`)를 옮기고 일반화한 것이다.
//! 파일만 읽고 쓴다(브라우저 검증은 이 컴퓨터의 크롬을 부른다). 서버와 데스크톱 앱, 명령 줄 도구가 같은 것을 쓴다.

pub mod analyze;
pub mod browser;
pub mod check;
pub mod checkpoint;
pub mod devenv;
pub mod diff;
pub mod docs;
pub mod export;
pub mod figures;
pub mod html;
pub mod infra;
pub mod json_edit;
pub mod prose;
pub mod review_gate;
pub mod slice;
pub mod source;
pub mod spec;
pub mod trace;
pub mod version;

use std::path::Path;

/// 폴더 바로 아래에 있으면 기존 코드 저장소로 보는 빌드 파일(이름 차례가 근거로 보일 차례다)
const CODE_SIGNAL_FILES: &[&str] = &["pom.xml", "build.gradle", "build.gradle.kts", "package.json", "go.mod", "Cargo.toml", "pyproject.toml", "requirements.txt"];

/// 그 폴더가 기존 코드 저장소로 보이면 그 근거(예: `pom.xml`)를 돌려준다. 서버(프로젝트 폴더·초안 쓰기 검사)와
/// 데스크톱 앱(폴더 미리 검사)이 이 한 곳의 기준을 쓴다.
/// - 코드 신호: 폴더 바로 아래의 빌드 파일(pom.xml, build.gradle(.kts), package.json, go.mod, Cargo.toml, pyproject.toml, requirements.txt,
///   `*.sln`, `*.csproj`), 또는 `src/` 폴더와 `.git`이 함께 있음
/// - 그런데 설계 원본(`design/`)도 버전(`versions/`)도 없을 때만 코드 저장소로 본다(설계 폴더에 빌드 파일이 함께 있는 것은 받는다)
pub fn code_folder_signal(dir: &Path) -> Option<String> {
    if !dir.is_dir() || dir.join("design").is_dir() || dir.join("versions").is_dir() {
        return None;
    }
    if let Some(name) = CODE_SIGNAL_FILES.iter().find(|name| dir.join(name).is_file()) {
        return Some(name.to_string());
    }
    // *.sln · *.csproj 는 이름 차례의 첫 것을 근거로 보인다(폴더를 읽는 차례와 상관없이 늘 같은 근거)
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut solutions: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| {
                let low = n.to_ascii_lowercase();
                low.ends_with(".sln") || low.ends_with(".csproj")
            })
            .collect();
        solutions.sort();
        if let Some(first) = solutions.into_iter().next() {
            return Some(first);
        }
    }
    (dir.join("src").is_dir() && dir.join(".git").exists()).then(|| "src/와 .git".to_string())
}

/// 인프라 PR(개발 코드 저장소에 올리는 인프라 파일)에 담는 경로인지: `infra/` 아래 전부, 맨 위의 `Dockerfile`과
/// compose 파일(`docker-compose*.yml`). 서버는 인프라 묶음과 개발환경 묶음에서 이 기준으로 골라 올린다.
/// 앱이 올릴 파일 목록을 미리 보일 때도 같은 기준을 쓴다
pub fn infra_pr_path(path: &str) -> bool {
    let top = !path.contains('/');
    let compose = top && path.starts_with("docker-compose") && (path.ends_with(".yml") || path.ends_with(".yaml"));
    (path.starts_with("infra/") && path.len() > "infra/".len()) || (top && path == "Dockerfile") || compose
}

#[cfg(test)]
mod tests {
    use super::{code_folder_signal, infra_pr_path};

    fn fresh(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-core-folder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 코드 폴더 판정은 서버와 데스크톱이 함께 쓰는 한 기준이다(contracts C-D)
    #[test]
    fn code_folders_are_told_by_build_files_or_src_with_git() {
        let maven = fresh("maven");
        std::fs::write(maven.join("pom.xml"), "<project/>").unwrap();
        std::fs::write(maven.join("package.json"), "{}").unwrap();
        assert_eq!(code_folder_signal(&maven).as_deref(), Some("pom.xml"), "빌드 파일이 여럿이면 정해진 차례의 첫 것");
        // 설계 폴더(design/ 이나 versions/ 가 있음)는 빌드 파일이 함께 있어도 코드 폴더가 아니다
        std::fs::create_dir_all(maven.join("versions")).unwrap();
        assert_eq!(code_folder_signal(&maven), None);

        let dotnet = fresh("dotnet");
        for name in ["Zeta.csproj", "Shop.sln", "Api.csproj"] {
            std::fs::write(dotnet.join(name), "").unwrap();
        }
        assert_eq!(code_folder_signal(&dotnet).as_deref(), Some("Api.csproj"), "폴더를 읽는 차례와 상관없이 이름 차례의 첫 것");

        let git_src = fresh("gitsrc");
        std::fs::create_dir_all(git_src.join("src")).unwrap();
        std::fs::create_dir_all(git_src.join(".git")).unwrap();
        assert_eq!(code_folder_signal(&git_src).as_deref(), Some("src/와 .git"));
        std::fs::remove_dir_all(git_src.join(".git")).unwrap();
        assert_eq!(code_folder_signal(&git_src), None, "src/ 만 있으면 코드 저장소로 보지 않음");

        let empty = fresh("empty");
        assert_eq!(code_folder_signal(&empty), None);
        assert_eq!(code_folder_signal(&empty.join("없는 폴더")), None, "없는 폴더는 판정하지 않음");
        let gradle = fresh("gradle");
        std::fs::write(gradle.join("build.gradle.kts"), "").unwrap();
        std::fs::create_dir_all(gradle.join("design")).unwrap();
        assert_eq!(code_folder_signal(&gradle), None);
        std::fs::remove_dir_all(gradle.join("design")).unwrap();
        assert_eq!(code_folder_signal(&gradle).as_deref(), Some("build.gradle.kts"));

        for dir in [maven, dotnet, git_src, empty, gradle] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn infra_pr_takes_infra_dockerfile_and_top_level_compose_files() {
        for ok in ["infra/terraform/main.tf", "infra/local-aws/.env.local-aws", "infra/migration/README.md", "Dockerfile", "docker-compose.yml", "docker-compose.dev.yml", "docker-compose.override.yaml"] {
            assert!(infra_pr_path(ok), "{ok}");
        }
        for no in ["infra/", "infrastructure/x.tf", ".env.example", "scripts/seed.sql", ".devcontainer/devcontainer.json", "app/Dockerfile", "deploy/docker-compose.yml", "Dockerfile.dev", "docker-compose.txt", "README.md"] {
            assert!(!infra_pr_path(no), "{no}");
        }
    }
}

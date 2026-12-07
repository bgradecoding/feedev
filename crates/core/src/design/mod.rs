//! 설계 원본을 다루는 도구: 검사, 버전 만들기와 되돌리기, 설계 문서 뽑기, 구성도·HTML 내보내기, 브라우저 검증, 독립 리뷰 관문.
//! 기존 도구(`tools/check.mjs`, `tools/version.mjs`, `tools/docs.mjs`, `tools/figures.mjs`, `tools/review.mjs`)를 옮기고 일반화한 것이다.
//! 파일만 읽고 쓴다(브라우저 검증은 이 컴퓨터의 크롬을 부른다). 서버와 데스크톱 앱, 명령 줄 도구가 같은 것을 쓴다.

pub mod analyze;
pub mod browser;
pub mod check;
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
pub mod spec;
pub mod trace;
pub mod version;

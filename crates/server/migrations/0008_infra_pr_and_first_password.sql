-- 처음 비밀번호: 시스템 관리자가 만들어 주거나 다시 정해 준 비밀번호로 로그인하면 앱이 먼저 비밀번호를 바꾸게 한다.
-- 켜는 때: 시스템 관리자가 계정을 만들 때, 관리자가 남의 비밀번호를 다시 정할 때. 끄는 때: 본인이 자기 비밀번호를 바꿀 때.
-- 처음 설정의 첫 관리자 계정과 이미 있던 계정은 켜지 않는다
alter table users add column if not exists must_change_password boolean not null default false;

-- 인프라 파일(infra/·Dockerfile·compose)을 개발 코드 저장소에 PR 로 올린 기록. 가지는 feedev/infra-<버전> 이다.
-- 같은 가지에 다시 올릴 때 가지 머리가 이 도구가 올린 커밋인지 보고, 같은 내용이면 앞 결과를 돌려주고,
-- 병합 요청만 못 만들었으면 요청만 다시 만든다. 저장소를 빼도 올린 기록은 남긴다(저장소 이름을 함께 적어 둔다)
create table infra_submissions (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  repo_id uuid references project_repos(id) on delete set null,
  -- 올린 저장소의 경로(소유자/이름)
  repo_name text not null default '',
  -- 인프라를 만든 기준 설계 버전(v0.2 · work)과 그 설계 폴더의 내용 해시(인프라 묶음의 treeHash)
  version text not null default '',
  tree_hash text not null default '',
  -- 올린 파일들의 내용 해시. 같은 내용을 두 번 올리지 않는 데 쓴다
  content_hash text not null,
  -- 올린 파일 경로(저장소 안 경로)
  files jsonb not null default '[]',
  branch text not null,
  commit_sha text not null,
  change_url text not null default '',
  change_number text not null default '',
  error text not null default '',
  submitted_by uuid references users(id),
  submitted_at timestamptz not null default now()
);
create index infra_submissions_recent on infra_submissions(project_id, submitted_at desc);
create index infra_submissions_branch on infra_submissions(project_id, repo_id, branch, submitted_at desc);

-- 프로젝트마다 마지막으로 로컬 AWS(LocalStack·내장 에뮬레이터)에 인프라를 만들고 확인한 결과.
-- 개요의 '인프라 · 배포 준비'는 이 확인이 지금 설계(treeHash)로 한 것일 때만 통과·실패로 보이고, 아니면 '확인 전'으로 보인다
create table infra_local_checks (
  project_id uuid primary key references projects(id) on delete cascade,
  version text not null default '',
  tree_hash text not null default '',
  endpoint text not null default '',
  passed boolean not null,
  summary text not null default '',
  checked_by uuid references users(id),
  checked_at timestamptz not null default now()
);

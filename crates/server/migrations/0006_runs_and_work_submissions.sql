-- 실행 기록: 에이전트의 마지막 답, 갱신한 때, 실행 전 승인. 구현 태스크 실행도 기록한다
alter table agent_runs add column summary text not null default '';
-- 끝나지 않은 실행이 마지막으로 소식을 보낸 때. 오래 소식이 없는 running 은 응답에서 끊김(interrupted)으로 보인다
alter table agent_runs add column updated_at timestamptz;
alter table agent_runs add column approved_by text not null default '';
alter table agent_runs add column approved_at timestamptz;
alter table agent_runs add column approval_provider text not null default '';
alter table agent_runs add column approval_external boolean not null default false;
alter table agent_runs add column approval_text text not null default '';
alter table agent_runs drop constraint if exists agent_runs_kind_check;
alter table agent_runs add constraint agent_runs_kind_check check (kind in ('feedback', 'instruction', 'fix', 'review-fix', 'code-task'));

-- 설계 작업을 저장소에 올린 기록. 같은 가지에 다시 올릴 때 가지 머리가 이 도구가 올린 커밋인지 보고,
-- 같은 내용이면 앞 결과를 돌려주고, 병합 요청만 못 만들었으면 요청만 다시 만든다
create table design_submissions (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  repo_id uuid not null references project_repos(id) on delete cascade,
  branch text not null,
  commit_sha text not null,
  -- 올린 파일들의 내용 해시
  content_hash text not null,
  change_url text not null default '',
  change_number text not null default '',
  error text not null default '',
  submitted_by uuid references users(id),
  submitted_at timestamptz not null default now()
);
create index design_submissions_branch on design_submissions(project_id, repo_id, branch, submitted_at desc);
create index design_submissions_content on design_submissions(project_id, repo_id, content_hash, submitted_at desc);

-- Phase 1: 에이전트 실행 이력과 교차 모델 독립 리뷰 감사 기록

create table agent_runs (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  user_id uuid references users(id),
  kind text not null check (kind in ('feedback', 'instruction', 'fix', 'review-fix')),
  session_id text not null default '',
  agent_id text not null,
  model text not null default '',
  agent_session_id text not null default '',
  branch text not null default '',
  prompt text not null,
  status text not null default 'running' check (status in ('running', 'succeeded', 'failed', 'stopped')),
  exit_code integer,
  duration_ms bigint not null default 0,
  cost_usd double precision,
  turns integer,
  check_passed boolean,
  check_summary text not null default '',
  changed_files jsonb not null default '[]',
  log_tail text not null default '',
  created_at timestamptz not null default now(),
  finished_at timestamptz
);
create index agent_runs_project on agent_runs(project_id, created_at desc);

create table design_reviews (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  user_id uuid references users(id),
  reviewer_kind text not null check (reviewer_kind in ('llm', 'agent')),
  reviewer_label text not null,
  model text not null default '',
  external boolean not null default false,
  approval_text text not null default '',
  bundle_digest text not null,
  file_count integer not null default 0,
  p0 integer not null default 0,
  p1 integer not null default 0,
  p2 integer not null default 0,
  p3 integer not null default 0,
  summary text not null default '',
  findings jsonb not null default '{}',
  markdown text not null default '',
  created_at timestamptz not null default now()
);
create index design_reviews_project on design_reviews(project_id, created_at desc);

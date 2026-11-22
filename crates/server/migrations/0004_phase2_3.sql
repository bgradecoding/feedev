-- Phase 2 & 3: AS-IS·RFP 분석 리포트, Spec-to-Task 구현 작업 DAG, 자동화 검증 실행 이력

create table analysis_reports (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  user_id uuid references users(id) on delete set null,
  summary text not null default '',
  as_is jsonb not null default '{}',
  extracted jsonb not null default '{}',
  created_at timestamptz not null default now()
);
create index analysis_reports_project on analysis_reports(project_id, created_at desc);

create table impl_tasks (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  task_key text not null,
  from_version text not null default '',
  to_version text not null default '',
  layer text not null check (layer in ('db', 'backend', 'frontend', 'infra', 'test')),
  title text not null,
  description text not null default '',
  depends_on jsonb not null default '[]',
  refs jsonb not null default '[]',
  context_slice jsonb not null default '{}',
  status text not null default 'todo' check (status in ('todo', 'running', 'review', 'done', 'blocked')),
  branch text not null default '',
  pr_url text not null default '',
  note text not null default '',
  created_by uuid references users(id) on delete set null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);
create index impl_tasks_project on impl_tasks(project_id, created_at desc);

create table test_runs (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  task_id uuid references impl_tasks(id) on delete set null,
  user_id uuid references users(id) on delete set null,
  command text not null,
  passed boolean not null,
  exit_code integer,
  duration_ms bigint not null default 0,
  summary text not null default '',
  linked_refs jsonb not null default '[]',
  output_tail text not null default '',
  created_at timestamptz not null default now()
);
create index test_runs_project on test_runs(project_id, created_at desc);

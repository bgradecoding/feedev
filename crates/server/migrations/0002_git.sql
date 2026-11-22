-- Git 호스트, 프로젝트의 Git 연결과 저장소, 확정한 피드백을 저장소에 올린 기록

-- 설계 원본을 Git 저장소에서 받는 프로젝트는 서버 폴더가 없다
alter table projects alter column root_path drop not null;

-- 쓸 수 있는 Git 호스트. 시스템 관리자가 정한다
create table git_hosts (
  id uuid primary key,
  provider text not null check (provider in ('github', 'gitlab', 'bitbucket')),
  name text not null unique,
  base_url text not null unique,
  api_url text not null,
  builtin boolean not null default false,
  created_at timestamptz not null default now()
);

-- 프로젝트의 Git 연결. 토큰은 암호화한 값만 둔다
create table git_connections (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  host_id uuid not null references git_hosts(id),
  label text not null,
  username text not null default '',
  token_sealed text not null,
  token_hint text not null default '',
  account text not null default '',
  created_by uuid references users(id),
  created_at timestamptz not null default now()
);
create index git_connections_project on git_connections(project_id);

create table project_repos (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  connection_id uuid not null references git_connections(id),
  role text not null check (role in ('design', 'as-is', 'code')),
  path text not null,
  branch text not null,
  subdir text not null default '',
  web_url text not null default '',
  state text not null default 'syncing' check (state in ('syncing', 'ready', 'error')),
  error text not null default '',
  head_commit text not null default '',
  head_subject text not null default '',
  head_at timestamptz,
  synced_at timestamptz,
  created_by uuid references users(id),
  created_at timestamptz not null default now(),
  unique (project_id, connection_id, path)
);
-- 설계 원본 저장소는 프로젝트에 하나
create unique index project_repos_one_design on project_repos(project_id) where role = 'design';

create table review_publications (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  repo_id uuid not null references project_repos(id) on delete cascade,
  session_id text not null,
  branch text not null,
  commit_sha text not null,
  -- 올린 파일들의 내용 해시. 같은 내용을 두 번 올리지 않는 데 쓴다
  content_hash text not null,
  change_url text not null default '',
  change_number text not null default '',
  error text not null default '',
  published_by uuid references users(id),
  published_at timestamptz not null default now()
);
create index review_publications_session on review_publications(project_id, session_id, published_at desc);

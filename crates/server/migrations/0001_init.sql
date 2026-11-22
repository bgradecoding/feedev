-- 계정, 프로젝트, 역할, 구성원, 로그인 세션, 기록
create table users (
  id uuid primary key,
  email text not null unique,
  name text not null,
  -- 자체 계정은 'local'. 뒤에 SSO를 붙이면 제공자 이름과 그쪽의 식별자를 적는다
  auth_provider text not null default 'local',
  external_id text,
  password_hash text,
  system_admin boolean not null default false,
  active boolean not null default true,
  created_at timestamptz not null default now()
);

create table roles (
  id text primary key,
  name text not null,
  description text not null default '',
  permissions text[] not null,
  builtin boolean not null default false
);

create table projects (
  id uuid primary key,
  slug text not null unique,
  name text not null,
  description text not null default '',
  root_path text not null,
  settings jsonb not null default '{}',
  archived boolean not null default false,
  created_at timestamptz not null default now()
);

create table memberships (
  project_id uuid not null references projects(id) on delete cascade,
  user_id uuid not null references users(id) on delete cascade,
  role_id text not null references roles(id),
  created_at timestamptz not null default now(),
  primary key (project_id, user_id)
);

create table auth_sessions (
  token_hash text primary key,
  user_id uuid not null references users(id) on delete cascade,
  client text not null default '',
  created_at timestamptz not null default now(),
  expires_at timestamptz not null
);
create index auth_sessions_user on auth_sessions(user_id);

-- 웹뷰에 로그인 쿠키를 놓을 때 쓰는 한 번짜리 표
create table auth_tickets (
  ticket_hash text primary key,
  user_id uuid not null references users(id) on delete cascade,
  expires_at timestamptz not null
);

create table audit_log (
  id bigserial primary key,
  at timestamptz not null default now(),
  user_id uuid,
  project_id uuid,
  action text not null,
  detail jsonb not null default '{}'
);
create index audit_log_project on audit_log(project_id, at desc);

-- 자료실: RFP, 요구사항, AS-IS 자료. 내용은 저장소(로컬 폴더 또는 S3)에 두고 여기에는 목록만 둔다
create table project_files (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  name text not null,
  category text not null,
  size bigint not null,
  content_type text not null,
  note text not null default '',
  storage_key text not null,
  uploaded_by uuid references users(id),
  uploaded_at timestamptz not null default now()
);
create index project_files_project on project_files(project_id, uploaded_at desc);

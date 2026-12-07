-- 동작 비교: 같은 요청을 AS-IS(기존 시스템)·TO-BE(새 시스템) 두 서버에 나란히 보내 응답을 견준 결과.
-- 이름 대조 이관률(추적)과 따로 센다. 버전·API 마다 최근 몇 건만 남긴다(서버가 오래된 것을 지운다)
create table equivalence_checks (
  id uuid primary key,
  project_id uuid not null references projects(id) on delete cascade,
  version text not null,
  interface_id text not null,
  method text not null default '',
  path text not null default '',
  verdict text not null check (verdict in ('same', 'different', 'error')),
  as_is_status integer,
  to_be_status integer,
  -- 다른 점 한 줄 요약(값은 넣지 않는다. 같으면 빈 글)
  diff_summary text not null default '',
  -- 화면에 다시 보일 결과: 두 주소, 보낸 요청(머리글은 이름만), 두 응답(머리글 일부·본문), 차이 목록, 값을 견주지 않은 칸
  detail jsonb not null default '{}',
  checked_by uuid references users(id) on delete set null,
  checked_at timestamptz not null default now()
);
create index equivalence_checks_latest on equivalence_checks(project_id, version, interface_id, checked_at desc);
create index equivalence_checks_recent on equivalence_checks(project_id, checked_at desc);

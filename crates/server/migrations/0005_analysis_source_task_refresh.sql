-- 분석한 레거시 원천(폴더 이름·커밋·가지·커밋하지 않은 변경)과, 다시 만든 설계와 내용이 달라진 진행 중 구현 태스크의 '갱신 필요' 표시

alter table analysis_reports add column if not exists source jsonb;
alter table impl_tasks add column if not exists stale_note text not null default '';

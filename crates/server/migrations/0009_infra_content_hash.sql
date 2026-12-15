-- 로컬 AWS 확인 결과를 설계 해시(treeHash)가 아니라 인프라 파일 내용으로 맞춘다.
-- 화면·문서만 바뀐 새 버전은 같은 인프라 파일을 만든다. 그때 앞서 한 확인이 '확인 전'으로 돌아가지 않게,
-- 확인한 인프라 파일(인프라 PR 에 올라갈 파일: infra/·Dockerfile·compose)의 내용 해시를 함께 남긴다.
-- 이 칸이 빈 예전 기록은 예전처럼 설계 해시로 견준다
alter table infra_local_checks add column if not exists content_hash text not null default '';

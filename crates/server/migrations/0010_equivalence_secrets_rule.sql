-- 동작 비교 결과(detail)의 비밀값을 가린 규칙의 판. 이 칸이 생기기 전에 저장한 결과는 0 이다.
-- 가리는 규칙이 넓어지면(값이 다음 줄에 있는 꼴, 설정 파일 꼴, XML 묶음 요소 등) 서버가 시작할 때 지금 판보다 낮은 결과를
-- 한 번 다시 가려 써 둔다. 넓어지기 전에 저장된 원문이 DB 에 남지 않게 한다
alter table equivalence_checks add column if not exists secrets_rule smallint not null default 0;

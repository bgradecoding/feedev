//! 덮어쓰기 전에 남기는 체크포인트(`.feedev/checkpoint/<종류>-<시각>/`)를 정리하는 한 기준.
//! 서버(리빌드 초안으로 design/ 을 바꿀 때)와 데스크톱 앱(로컬 폴더에 초안·파일을 덮어쓸 때)이 같은 폴더에 같은 꼴의 이름으로 남기므로,
//! 어느 쪽이 정리하든 이 규칙을 쓴다. 폴더 이름(남긴 컴퓨터의 지역 시각)은 보지 않는다: 시간대·서머타임이 바뀌거나
//! 다른 시간대의 명령 줄이 섞이면 이름의 글자 차례가 만든 차례와 어긋난다

use std::{fs, path::Path, time::UNIX_EPOCH};

/// 종류(`draft`·`export`)마다 남기는 체크포인트 수(방금 만든 것도 센다)
pub const KEPT: usize = 5;

/// 체크포인트를 만든 때(유닉스 시각, 나노초): checkpoint.json 의 `at`(RFC 3339), 없거나 읽지 못하면 그 폴더를 마지막으로 바꾼 때
pub fn made_at(slot: &Path) -> Option<i128> {
    let stamped = fs::read_to_string(slot.join("checkpoint.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|meta| meta.get("at").and_then(serde_json::Value::as_str).and_then(rfc3339_nanos));
    stamped.or_else(|| {
        let modified = fs::metadata(slot).and_then(|m| m.modified()).ok()?;
        Some(match modified.duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        })
    })
}

/// `dir` 안의 `<kind>-*` 체크포인트를 최근 `keep` 개만 남기고, 지운 것의 이름을 돌려준다.
/// 방금 만든 것(`current`)은 어떤 경우에도 지우지 않고 그 수에 넣는다. 나머지는 만든 때(`made_at`, 모르면 가장 이른 것으로 본다)가
/// 늦은 것부터 남긴다(같으면 이름 차례). 다른 종류와 체크포인트가 아닌 파일(`.gitignore`)은 건드리지 않는다
pub fn prune(dir: &Path, kind: &str, keep: usize, current: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let prefix = format!("{kind}-");
    let current = current.file_name();
    let mut others: Vec<(i128, String)> = entries
        .flatten()
        .filter(|e| e.path().is_dir() && Some(e.file_name().as_os_str()) != current)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix))
        .map(|name| (made_at(&dir.join(&name)).unwrap_or(i128::MIN), name))
        .collect();
    let room = keep.saturating_sub(1);
    if others.len() <= room {
        return Vec::new();
    }
    others.sort();
    others.truncate(others.len() - room);
    others.into_iter().filter(|(_, name)| fs::remove_dir_all(dir.join(name)).is_ok()).map(|(_, name)| name).collect()
}

/// 숫자만 든 조각을 수로 읽는다(부호·빈칸은 받지 않는다)
fn digits(b: &[u8]) -> Option<i64> {
    (!b.is_empty() && b.iter().all(u8::is_ascii_digit)).then(|| b.iter().fold(0i64, |n, d| n * 10 + i64::from(d - b'0')))
}

/// 그레고리력 날짜의 유닉스 날 수(1970-01-01 이 0)
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// RFC 3339 시각(`2026-12-08T09:30:00.25+09:00`, `…Z`)을 유닉스 시각(나노초)으로 읽는다. 꼴이 다르면 `None`
fn rfc3339_nanos(text: &str) -> Option<i128> {
    let b = text.trim().as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (digits(&b[0..4])?, digits(&b[5..7])?, digits(&b[8..10])?);
    let (hour, minute, second) = (digits(&b[11..13])?, digits(&b[14..16])?, digits(&b[17..19])?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut i = 19;
    let mut nanos = 0i128;
    if b[i] == b'.' {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        // 나노초 아래 자리는 버린다
        let kept = &b[start..i.min(start + 9)];
        nanos = i128::from(digits(kept)?) * 10i128.pow(9 - kept.len() as u32);
    }
    let offset = match b.get(i..)? {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let (oh, om) = (digits(&[*h1, *h2])?, digits(&[*m1, *m2])?);
            if oh > 23 || om > 59 {
                return None;
            }
            (oh * 3600 + om * 60) * if *sign == b'-' { -1 } else { 1 }
        }
        _ => return None,
    };
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(i128::from(seconds) * 1_000_000_000 + nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("feedev-core-checkpoint-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 시험용 체크포인트 하나(at 을 주면 checkpoint.json 에 적는다)
    fn slot(dir: &Path, name: &str, at: Option<&str>) {
        fs::create_dir_all(dir.join(name).join("design")).unwrap();
        if let Some(at) = at {
            fs::write(dir.join(name).join("checkpoint.json"), format!("{{\"reason\":\"시험\",\"at\":\"{at}\"}}")).unwrap();
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir).unwrap().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        out.sort();
        out
    }

    #[test]
    fn rfc3339_times_are_read_with_their_offsets() {
        assert_eq!(rfc3339_nanos("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_nanos("1970-01-01T09:00:00+09:00"), Some(0), "+09:00 은 아홉 시간 앞선 지역 시각");
        assert_eq!(rfc3339_nanos("1969-12-31T23:59:59.5-00:00"), Some(-500_000_000));
        // 서버·앱이 적는 꼴(chrono 의 to_rfc3339: 나노초와 +00:00)
        assert_eq!(rfc3339_nanos("2026-12-08T08:29:52.123456789+00:00"), Some(1_796_718_592_123_456_789));
        assert_eq!(rfc3339_nanos("2026-12-08T17:29:52.123456789123+09:00"), rfc3339_nanos("2026-12-08T08:29:52.123456789Z"), "나노초 아래는 버림");
        assert_eq!(rfc3339_nanos("2000-02-29T00:00:00Z"), Some(951_782_400_000_000_000), "윤날");
        for bad in ["", "2026-12-08", "2026-12-08T08:29:52", "2026-13-01T00:00:00Z", "2026-12-08T24:00:00Z", "2026-12-08T08:29:52+0900", "2026-12-08T08:29:52.Z", "+026-12-08T08:29:52Z", "2026-12-08T08:29:52Zjunk"] {
            assert_eq!(rfc3339_nanos(bad), None, "{bad}");
        }
    }

    /// 만든 때로 오래된 것을 고르고, 방금 만든 것은 이름·시각이 어떻든 남긴다. 다른 종류와 체크포인트가 아닌 것은 건드리지 않는다
    #[test]
    fn checkpoints_are_pruned_by_when_they_were_made_and_the_current_one_stays() {
        let dir = fresh("prune");
        // 이름은 늦지만(동쪽 시간대에서 남김) 만든 때는 이른 것 다섯
        for i in 0..5 {
            slot(&dir, &format!("draft-29991231-23590{i}"), Some(&format!("2001-01-01T00:00:0{i}Z")));
        }
        // 이름은 이르지만 가장 최근에 남긴 것(서쪽으로 옮긴 뒤)
        slot(&dir, "draft-20000101-000000", Some("2026-12-08T17:00:00+09:00"));
        // checkpoint.json 이 없는 것은 폴더를 바꾼 때(지금)로 본다
        slot(&dir, "draft-00000000-000000", None);
        // 방금 만든 것: 만든 때가 가장 이르더라도 지우지 않는다
        slot(&dir, "draft-19990101-000000", Some("1990-01-01T00:00:00Z"));
        slot(&dir, "export-20010101-000000", Some("1970-01-01T00:00:00Z"));
        fs::write(dir.join(".gitignore"), "*\n").unwrap();
        let mut gone = prune(&dir, "draft", KEPT, &dir.join("draft-19990101-000000"));
        gone.sort();
        assert_eq!(gone, vec!["draft-29991231-235900", "draft-29991231-235901", "draft-29991231-235902"]);
        assert_eq!(
            names(&dir),
            vec![".gitignore", "draft-00000000-000000", "draft-19990101-000000", "draft-20000101-000000", "draft-29991231-235903", "draft-29991231-235904", "export-20010101-000000"],
            "방금 만든 것 + 만든 때가 늦은 넷. 다른 종류(export-)와 .gitignore 는 그대로"
        );
        // 남길 수보다 적으면 지우지 않는다
        assert!(prune(&dir, "export", KEPT, &dir.join("export-20010101-000000")).is_empty());
        assert!(prune(&dir.join("없는 폴더"), "draft", KEPT, &dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

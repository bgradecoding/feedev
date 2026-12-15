#!/usr/bin/env python3
"""FEEDEV를 빌드하고 이 PC 전용 ISOS 시연 환경을 만들거나 다시 연다."""
import argparse
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
SAMPLE = ROOT / "examples" / "isos"
HOST = "127.0.0.1"
EMAIL = "demo@isos.example"


def port(value):
    number = int(value)
    if not 1 <= number <= 65535:
        raise argparse.ArgumentTypeError("포트는 1부터 65535 사이여야 합니다.")
    return number


def demo(args):
    # 일반 앱의 서버 주소, 자동 로그인, 스크립트, DB, 저장 공간 설정을 가져오지 않는다.
    env = {k: v for k, v in os.environ.items() if not k.startswith("FEEDEV_")}
    for key in ("PGHOSTADDR", "PGSERVICE", "PGDATABASE", "DATABASE_URL"):
        env.pop(key, None)
    env["PGHOST"] = HOST
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    home = args.home.expanduser().resolve()
    work = home / "ISOS"
    config = home / "database"
    server = ROOT / "target" / "debug" / ("feedev-server.exe" if os.name == "nt" else "feedev-server")
    if home == ROOT or ROOT in home.parents:
        sys.exit("시연 폴더는 저장소 밖에 두세요. --home 으로 다른 폴더를 지정할 수 있습니다.")
    if args.desktop and sys.platform != "darwin":
        sys.exit("앱 묶음은 macOS에서 지원합니다. 브라우저 시연은 --desktop 없이 실행하세요.")
    for command in ("createdb", "psql", "cargo", "git"):
        if not shutil.which(command):
            sys.exit(f"{command} 명령이 필요합니다. examples/isos/README.md를 확인하세요.")
    if not args.setup_only:
        with socket.socket() as sock:
            try:
                sock.bind((HOST, args.port))
            except OSError:
                sys.exit(f"{args.port} 포트를 사용할 수 없습니다. 시연이 이미 실행 중인지 확인하거나 --port 로 바꾸세요.")

    def run(*cmd, **extra):
        subprocess.run(cmd, check=True, cwd=ROOT, env={**env, **extra})

    def sql(database, query):
        return subprocess.check_output(
            ["psql", "-XAtw", "-v", "ON_ERROR_STOP=1", "-d", database, "-c", query],
            cwd=ROOT, env=env, text=True,
        ).strip()

    # 저장하는 값은 전용 DB 이름과 PostgreSQL 포트뿐이다.
    home.mkdir(mode=0o700, parents=True, exist_ok=True)
    fresh = not config.exists()
    if not fresh:
        match = re.fullmatch(r"(feedev_isos_demo_[0-9a-f]{16}) ([0-9]{1,5})", config.read_text().strip())
        if not match:
            sys.exit(f"시연 DB 설정을 확인하세요. {config}")
        db, pgport = match.groups()
        env["PGPORT"] = pgport
        sql(db, "SELECT 1")
    else:
        if any(home.iterdir()):
            sys.exit(f"기존 폴더를 보호하기 위해 중단했습니다. --home 으로 빈 폴더를 지정하세요. {home}")
        db = "feedev_isos_demo_" + secrets.token_hex(8)
        pgport = env.get("PGPORT") or "5432"
        if not re.fullmatch("[0-9]{1,5}", pgport) or not 1 <= int(pgport) <= 65535:
            sys.exit("PGPORT 설정을 확인하세요.")
        env["PGPORT"] = pgport
        sql("postgres", "SELECT 1")
    url = f"postgres://{HOST}:{pgport}/{db}"
    if args.desktop:
        run("sh", "tools/package-macos.sh", "debug")
    else:
        run("cargo", "build", "--locked", "-p", "feedev-server")
    run(server, "design", "check", "--root", SAMPLE)
    run(server, "design", "verify", "--root", SAMPLE)

    if fresh:
        with config.open("x", encoding="ascii") as settings:
            try:
                run("createdb", "-w", db)
            except subprocess.CalledProcessError:
                settings.close()
                config.unlink()
                raise
            settings.write(f"{db} {pgport}\n")
    env["DATABASE_URL"] = url
    # project-add 가 테이블을 만들고 등록한다. 중간에 끊겼다면 빠진 단계만 이어 간다.
    registered = sql(db, "SELECT to_regclass('public.projects')") and sql(
        db, "SELECT 1 FROM projects WHERE slug = 'isos'"
    )
    if not work.exists() and not registered:
        with tempfile.TemporaryDirectory(dir=home) as temp:
            copy = Path(temp) / "ISOS"
            for name in ("design", "versions"):
                shutil.copytree(SAMPLE / name, copy / name)
            copy.rename(work)
    if not (work / "design" / "model.json").is_file():
        sys.exit(f"시연 작업 폴더를 찾을 수 없습니다. 기존 작업본을 복구하세요. {work}")
    if not registered:
        run(server, "project-add", "--slug", "isos", "--name", "ISOS", "--root", work)
    print(f"ISOS 작업 폴더  {work}\n시연 계정  {EMAIL}", flush=True)
    if not sql(db, f"SELECT 1 FROM users WHERE email = '{EMAIL}'"):
        chosen = os.environ.get("FEEDEV_ISOS_PASSWORD")
        password = chosen or secrets.token_urlsafe(18)
        run(server, "user-add", "--email", EMAIL, "--name", "시연 관리자", "--system-admin",
            FEEDEV_PASSWORD=password)
        if not chosen:
            print(f"시연 비밀번호  {password}\n지금 한 번만 표시됩니다. 안전하게 보관하세요.", flush=True)
    else:
        print("이 PC에서 사용하던 시연 비밀번호로 로그인하세요.", flush=True)
    if args.setup_only:
        return

    bind = f"{HOST}:{args.port}"
    app_data = home / "app"
    if args.desktop:
        app = ROOT / "dist/debug/FEEDEV.app/Contents/MacOS/feedev"
        run(app, FEEDEV_LOCAL_PORT=str(args.port), FEEDEV_DATABASE_URL=url,
            FEEDEV_APP_DATA_DIR=str(app_data), FEEDEV_SECRET_STORE="file",
            FEEDEV_DEV_SERVER=f"http://{bind}", FEEDEV_DEV_EMAIL=EMAIL)
    else:
        print(f"브라우저에서 http://{bind}/ 접속 → 로그인 → ISOS 선택\n종료  Ctrl+C", flush=True)
        run(server, "serve", "--bind", bind, "--shell-dir", ROOT / "shell", "--data-dir", app_data / "server")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--desktop", action="store_true", help="macOS 앱으로 시연")
    modes.add_argument("--setup-only", action="store_true", help="계정과 프로젝트를 준비하고 종료")
    parser.add_argument("--home", type=Path, default=Path.home() / "FEEDEV-ISOS", help="전용 시연 폴더")
    parser.add_argument("--port", type=port, default=14320, help="시연 서버 포트 (기본 14320)")
    try:
        demo(parser.parse_args())
    except KeyboardInterrupt:
        pass
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    except OSError as error:
        sys.exit(str(error))

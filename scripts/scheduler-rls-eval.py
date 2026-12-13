#!/usr/bin/env python3
"""使い捨て評価 DB の scheduler 権限を読み取り専用で確認する。
前提: roles.sql 適用済み、文書取込済み、PGDATABASE と PGUSER を設定。
"""
import json
import os
import pathlib
import subprocess

ROOT = pathlib.Path(__file__).resolve().parents[1]
DB = os.environ["PGDATABASE"]
REPORT_DIR = ROOT / "data" / "scheduler-rls"
ADMIN = os.environ["PGUSER"]


def psql_user(user: str, sql: str) -> str:
    result = subprocess.run(
        ["psql", "-U", user, "-d", DB, "-Atc", sql],
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"psql({user}) failed: {result.stderr.strip()}")
    return result.stdout.strip()


def main() -> int:
    REPORT_DIR.mkdir(parents=True, exist_ok=True)
    results: dict = {"checks": []}

    def check(name: str, ok: bool, detail: str = "") -> None:
        results["checks"].append({"name": name, "ok": bool(ok), "detail": detail})

    bypass = psql_user(ADMIN,
        "SELECT rolbypassrls FROM pg_roles WHERE rolname='systivra_scheduler';"
    )
    check("scheduler は BYPASSRLS を持たない", bypass == "f", bypass)
    policies = int(psql_user(ADMIN, (
        "SELECT count(*) FROM pg_policies WHERE policyname='scheduler_scope' "
        "AND (schemaname||'.'||tablename) IN "
        "('core.job','core.project');"
    )))
    check("scheduler_scope が 2 表にある", policies == 2, str(policies))
    app_policy = int(psql_user(ADMIN, (
        "SELECT count(*) FROM pg_policies "
        "WHERE policyname='scheduler_scope' AND 'systivra_app' = ANY(roles);"
    )))
    check("方針は app に適用されない", app_policy == 0, str(app_policy))

    total_chunks = int(psql_user(ADMIN, "SELECT count(*) FROM corpus.chunk;"))
    visible_chunks = int(psql_user("systivra_scheduler", "SELECT count(*) FROM corpus.chunk;"))
    check(
        "scheduler は corpus を横断閲覧できない",
        visible_chunks == 0 and total_chunks > 0,
        f"total={total_chunks} visible={visible_chunks}",
    )
    job_rows = int(psql_user("systivra_scheduler", "SELECT count(*) FROM core.job;"))
    check("scheduler は core.job を横断閲覧できる", job_rows > 0, str(job_rows))
    session_delete = psql_user(
        ADMIN, "SELECT has_table_privilege('systivra_scheduler','core.session','DELETE');"
    )
    check("scheduler はセッションを掃除できる", session_delete == "t", session_delete)
    ok = sum(1 for item in results["checks"] if item["ok"])
    results["passed"] = ok
    results["total"] = len(results["checks"])
    out = REPORT_DIR / "report.json"
    out.write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(results, ensure_ascii=False, indent=2))
    print(f"\n{ok}/{results['total']} checks passed\nwritten: {out}")
    return 0 if ok == results["total"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Disposable PG16 + mock IdP end-to-end test. No existing database or tenant."""
import contextlib
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from uuid import uuid4
from http.cookiejar import CookieJar

ROOT = Path(__file__).resolve().parents[1]
API = Path(os.getenv("IAM_API_BIN", ROOT / "target/debug/fumishiru-api")).resolve()


def port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def run(*args, env):
    return subprocess.run(args, cwd=ROOT, env=env, capture_output=True, text=True, check=True).stdout.strip()


@contextlib.contextmanager
def server(command, env, url):
    proc = subprocess.Popen(command, env=env, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(120):
            if proc.poll() is not None:
                raise RuntimeError("test process stopped")
            try:
                with urllib.request.urlopen(url + "/healthz", timeout=1) as response:
                    if response.status == 200:
                        break
            except OSError:
                time.sleep(.1)
        else:
            raise TimeoutError("test process")
        yield
    finally:
        proc.terminate()
        proc.wait(timeout=10)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def verify(work, env):
    def sql(statement):
        return run("psql", "-XAt", "-v", "ON_ERROR_STOP=1", "-c", statement, env=env)

    if not sql("SHOW server_version").startswith("16."):
        raise RuntimeError("PostgreSQL 16 required")
    run("bash", "deployment/postgres/init/10-apply-migrations.sh", env=env)
    run("psql", "-X", "-f", "deployment/postgres/roles.sql", env=env)
    sql("""INSERT INTO core.workspace(code,name) VALUES ('IAM','IAM');
            INSERT INTO core.project(workspace_id,code,name,source_kind) SELECT id,'A','A','DIR' FROM core.workspace;
            INSERT INTO core.app_user(login_id,display_name)
            SELECT 'reader-'||i,'担当者 '||i FROM generate_series(1,201) AS i""")
    db_secret = secrets.token_urlsafe(32)
    # Do not place the disposable database password in the argument list.
    subprocess.run(["psql", "-Xq", "-v", "ON_ERROR_STOP=1"], env=env, check=True,
                   input=f"ALTER ROLE systivra_app PASSWORD '{db_secret}';", text=True)
    secret = secrets.token_urlsafe(32)
    token = secrets.token_urlsafe(32)
    api_port, idp_port = port(), port()
    while api_port == idp_port:
        idp_port = port()
    api = f"http://127.0.0.1:{api_port}"
    issuer = f"http://localhost:{idp_port}"
    env.update(
        PORT=str(api_port), PUBLIC_BASE_URL=api, SESSION_SECRET=secrets.token_urlsafe(32),
        AUTH_RATE_LIMIT_CAPACITY="40",
        OIDC_ISSUER=issuer, OIDC_CLIENT_ID="systivra-eval", OIDC_CLIENT_SECRET=secret,
        OIDC_ROLE_MODE="directory", MOCK_IDP_GROUP_ID=str(uuid4()), SESSION_COOKIE_SECURE="false", SESSION_IDLE_MINUTES="1",
        SCIM_BEARER_TOKEN=token, FUMISHIRU_DATA_DIR=str(work / "store"),
        MOCK_IDP_ISSUER=issuer, MOCK_IDP_PORT=str(idp_port), MOCK_IDP_CLIENT_SECRET=secret,
        MOCK_IDP_KEY_DIR=str(work / "keys"), MOCK_IDP_SUBJECT="iam-reader",
        DATABASE_URL=f"postgres://systivra_app:{db_secret}@127.0.0.1:{env['PGPORT']}/postgres",
    )
    client = urllib.request.build_opener(NoRedirect, urllib.request.HTTPCookieProcessor(CookieJar()))

    def request(path, expected=200, body=None, method="GET"):
        headers = {"Content-Type": "application/json"}
        if path.startswith("/scim/"):
            headers["Authorization"] = "Bearer " + token
        data = json.dumps(body).encode() if body is not None else None
        if path == "/api/v1/auth/oidc/backchannel-logout":
            headers["Content-Type"] = "application/x-www-form-urlencoded"
            data = urllib.parse.urlencode(body).encode()
        req = urllib.request.Request(api + path if path.startswith("/") else path,
                                     data=data,
                                     headers=headers, method=method)
        try:
            response = client.open(req, timeout=8)
        except urllib.error.HTTPError as e:
            response = e
        with response:
            assert response.status == expected, (path.partition("?")[0], response.status, expected)
            if expected in (302, 303):
                return response.headers["Location"]
            return json.loads(response.read() or b"{}")

    common = {k: env[k] for k in ("PATH", "HOME", "LANG", "LD_LIBRARY_PATH") if k in env}
    idp_env = {**common, **{k: v for k, v in env.items() if k.startswith("MOCK_IDP_")}}
    api_env = {k: v for k, v in env.items() if not k.startswith(("MOCK_IDP_", "PG"))}
    @contextlib.contextmanager
    def services(subject="iam-reader", mode="directory", overage=False):
        provider = dict(idp_env, MOCK_IDP_SUBJECT=subject, MOCK_IDP_GROUP_OVERAGE=str(int(overage)))
        with server(["python3", "scripts/mock-oidc-idp.py"], provider, issuer):
            with server([str(API)], dict(api_env, OIDC_ROLE_MODE=mode), api):
                yield

    project_id = sql("SELECT id FROM core.project WHERE code='A'")
    original = f"/projects/{project_id}/documents?revision=v1"

    def login():
        location = request("/api/v1/auth/oidc/start?" + urllib.parse.urlencode({"return_to": original}), 303)
        return request(request(location, 302), 303)

    with services():
        users = "/scim/v2/Users"
        first = request(users)
        last = request(users + "?startIndex=201&count=200")
        assert first["totalResults"] == 201 and first["itemsPerPage"] == 200
        assert last["itemsPerPage"] == 1 and last["startIndex"] == 201
        assert len({u["id"] for u in first["Resources"] + last["Resources"]}) == 201
        assert request(users + "?count=0")["Resources"] == []
        filtered = request(users + "?" + urllib.parse.urlencode({"filter": 'userName eq "reader-2"'}))
        assert filtered["totalResults"] == 1
        print("PG16: 201 users, two disjoint pages, count-only and filter OK")
        user = request(users, 201, {"userName": "member"}, "POST")
        group = request("/scim/v2/Groups", 201, {"displayName": "経理", "members": [{"value":user["id"]}]}, "POST")
        assert request("/scim/v2/Groups")["schemas"] == first["schemas"]
        assert request("/scim/v2/Groups/" + group["id"])["members"][0]["value"] == user["id"]
        assert sql("SELECT count(*) FROM core.audit_log WHERE action IN ('scim.user.created','scim.group.created','scim.member.role_changed') AND trace_id IS NOT NULL") == "3"
        print("PG16: SCIM group, role assignment and corresponding audit records OK")
        roles = "urn:systivra:params:scim:schemas:extension:role"
        groups = "/scim/v2/Groups"
        gid = groups + "/" + group["id"]
        first_id = user["id"]
        second_id, third_id = [request(users, 201, {"userName": login_id}, "POST")["id"]
                               for login_id in ("member-b", "member-c")]

        def patch(operation):
            result = request(gid, 200, {"Operations": [operation]}, "PATCH")
            return {item["value"] for item in result["members"]}

        patch({"op": "replace", "path": roles, "value": {"role": "TESTER"}})
        for _ in range(2):
            assert patch({"op": "add", "value": {"members": [{"value": second_id}]}}) == {first_id, second_id}
        assert patch({"op": "add", "path": "members", "value": [{"value": third_id}]}) == {first_id, second_id, third_id}
        assert patch({"op": "remove", "path": f'members[value eq "{second_id}"]'}) == {first_id, third_id}
        assert sql("SELECT count(*) FROM core.project_member WHERE role='TESTER'") == "2"
        assert sql(f"SELECT role FROM core.project_member WHERE user_id='{second_id}'") == "VIEWER"
        assert patch({"op": "replace", "path": "members", "value": [{"value": second_id}]}) == {second_id}
        assert patch({"op": "remove", "path": "members"}) == set()
        assert patch({"op": "add", "path": "members", "value": [{"value": first_id}]}) == {first_id}
        personal = users + "/" + first_id
        for active in (False, True):
            request(personal, 200, {"Operations": [{"op": "replace", "path": "active", "value": active}]}, "PATCH")
            assert request(personal)["active"] == active
        sql(f"""INSERT INTO core.external_identity(user_id,provider,subject) VALUES ('{first_id}','{issuer}','former');
                INSERT INTO core.session(id,user_id,expires_at) VALUES (gen_random_uuid(),'{first_id}',now()+interval '1 hour');
                INSERT INTO core.api_token(user_id,token_hash,name) VALUES ('{first_id}',decode(replace(gen_random_uuid()::text,'-',''),'hex'),'local')""")
        request(personal, 204, method="DELETE")
        request(personal, 404)
        assert request(users + "?" + urllib.parse.urlencode({"filter": 'userName eq "member"'}))["totalResults"] == 0
        assert request(gid)["members"] == []
        assert sql(f"SELECT count(*) FROM core.external_identity WHERE user_id='{first_id}'") == "0"
        for table in ("session", "api_token"):
            assert sql(f"SELECT count(*) FROM core.{table} WHERE user_id='{first_id}' AND revoked_at IS NULL") == "0"
        successor = request(users, 201, {"userName": "member"}, "POST")["id"]
        assert successor != first_id
        assert sql(f"SELECT count(*) FROM core.project_member WHERE user_id='{successor}'") == "0"
        assert sql(f"SELECT count(*) FROM core.audit_log WHERE target_id='{first_id}' AND action='scim.user.deleted'") == "1"
        print("PG16: SCIM add/retry, targeted remove, replace, clear, suspend, retire and rehire OK")

        sql(f"""INSERT INTO core.external_identity(user_id,provider,subject)
                SELECT id,'{issuer}',CASE login_id WHEN 'reader-2' THEN 'iam-reader' ELSE 'iam-owner' END
                FROM core.app_user WHERE login_id IN ('reader-2','reader-3');
                INSERT INTO core.project_member(project_id,user_id,role,role_source)
                SELECT p.id,u.id,CASE u.login_id WHEN 'reader-2' THEN 'VIEWER' ELSE 'OWNER' END,'SCIM'
                FROM core.project p, core.app_user u WHERE u.login_id IN ('reader-2','reader-3')""")
        mapping = request(groups, 201, {"displayName": "企画", "externalId": env["MOCK_IDP_GROUP_ID"],
            roles: {"role": "ARCHITECT"}}, "POST")
        request(groups + "/" + mapping["id"], 200, {"Operations": [
            {"op": "replace", "path": "displayName", "value": "企画開発"}]}, "PATCH")
        assert login() == original
        assert request("/api/v1/auth/me")["memberships"][0]["role"] == "ARCHITECT"
        request("/api/v1/auth/logout", 204, method="POST")
    last_login = "SELECT last_login_at FROM core.external_identity WHERE subject='iam-reader'"
    successful_login = sql(last_login)
    assert successful_login
    with services(overage=True):
        assert login() == "/login?sso_error=groups_incomplete"
        assert sql(last_login) == successful_login
        assert sql("SELECT count(*) FROM core.session WHERE revoked_at IS NULL") == "0"
        assert sql("SELECT count(*) FROM core.project_member WHERE role='ARCHITECT'") == "1"
        print("PG16 + mock OIDC: stable issuer/group ID after rename; incomplete groups stop before role/session update OK")
    with services(subject="iam-owner"):
        assert login() == original
        members_path = f"/api/v1/projects/{project_id}/members"
        members = request(members_path)["members"]
        assert all(m["user_id"] != first_id for m in members)
        for m in members:
            if m["role_source"] == "SCIM":
                path = members_path + "/" + m["user_id"]
                change = {"role": m["role"], "expected_role": m["role"],
                          "expected_role_source": "SCIM", "preserve_role": True}
                request(path, 400, {"role": m["role"]}, "PATCH")
                request(path, 204, change, "PATCH")
                # A second administrator still has the original source on screen.
                assert request(path, 409, change, "PATCH")["code"] == "CONFLICT_MEMBER_CHANGED"
        updated = request(members_path)["members"]
        assert all(m["role_source"] == "MANUAL" for m in updated)
        assert [(m["user_id"], m["role"]) for m in members] == [(m["user_id"], m["role"]) for m in updated]
        assert sql(f"SELECT count(*) FROM core.audit_log WHERE action='project.member.role_changed' AND project_id='{project_id}'") == str(len(members))
        member = next(m for m in updated if m["role"] == "ARCHITECT")
        change = {"role": "TESTER", "expected_role": "ARCHITECT", "expected_role_source": "MANUAL"}
        path = members_path + "/" + member["user_id"]
        request(path, 204, change, "PATCH")
        assert request(path, 409, change, "PATCH")["code"] == "CONFLICT_MEMBER_CHANGED"
        request(path, 204, {**change, "role": "ARCHITECT", "expected_role": "TESTER"}, "PATCH")
        history = f"/api/v1/projects/{project_id}/retrieval-runs"
        sql("""INSERT INTO corpus.retrieval_run
            (id,project_id,query,strategy,request,response_stats,latency_ms,created_by)
            SELECT gen_random_uuid(),p.id,concat('sample-',r.login),'auto','{}','{}',1,u.id
            FROM core.project p CROSS JOIN (VALUES ('reader-3'),('reader-2'),('legacy')) AS r(login)
            LEFT JOIN core.app_user u ON u.login_id=r.login WHERE p.code='A'""")
        assert [r["query"] for r in request(history)["items"]] == ["sample-reader-3"]
        assert len(request(history + "?scope=project")["items"]) == 3
        assert sql("""SELECT count(*) FROM core.audit_log WHERE action='knowledge.retrieval_history.read'
                      AND detail->>'returned'='3' AND detail::text NOT LIKE '%sample-%'""") == "1"
        request("/api/v1/auth/logout", 204, method="POST")
        print("PG16 + mock OIDC: last Owner preserved; stale source/role rejected; own and audited history OK")
    sql("""INSERT INTO core.project(workspace_id,code,name,source_kind) SELECT id,'B','B','DIR' FROM core.workspace;
           INSERT INTO core.project_member(project_id,user_id,role,role_source)
           SELECT p.id,u.id,'VIEWER','MANUAL' FROM core.project p,core.app_user u
           WHERE u.login_id='reader-2' AND p.code='B'""")
    with services(mode="manual", overage=True):
        assert login() == original
        me = request("/api/v1/auth/me")
        assert {m["project_code"]: m["role"] for m in me["memberships"]} == {"A":"ARCHITECT","B":"VIEWER"}
        assert login() == original
        sessions = request("/api/v1/auth/sessions")["sessions"]
        assert len(sessions) == 2
        other = next(s["id"] for s in sessions if not s["current"])
        request("/api/v1/auth/sessions/" + other, 204, method="DELETE")
        assert login() == original
        assert request("/api/v1/auth/logout-all", 200, method="POST")["revoked"] == 1
        request("/api/v1/auth/logout", 204, method="POST")
        assert sql("SELECT count(*) FROM core.session WHERE revoked_at IS NULL") == "0"
        assert sql("SELECT count(*) FROM core.audit_log WHERE action LIKE 'auth.%' AND project_id IS NOT NULL") == "0"
        assert sql("SELECT count(*) FROM core.audit_log WHERE action='auth.sso.login' AND result='SUCCESS' AND length(detail->>'session_sha256')=64") == "5"
        assert sql("SELECT count(*) FROM core.audit_log WHERE action IN ('auth.logout','auth.session.revoked','auth.session.others_revoked') AND detail->>'revoked'='1' AND trace_id IS NOT NULL") == "5"
        assert sql("SELECT count(*) FROM core.audit_log a CROSS JOIN core.session s WHERE a.action LIKE 'auth.%' AND a.detail::text LIKE '%'||s.id::text||'%'") == "0"
        print("PG16 + mock OIDC: manual two-project login, per-session, other sessions, logout and account-only audit OK")

        # Test-only failure between receipt and revocation. Never install in an existing DB.
        assert login() == original
        notification = request(issuer + "/logout-token", 200, {}, "POST")
        callback = "/api/v1/auth/oidc/backchannel-logout"
        sql("""CREATE FUNCTION core.iam_test_pause() RETURNS trigger LANGUAGE plpgsql
               AS $$ BEGIN RAISE EXCEPTION 'disposable fixture'; END $$;
               CREATE TRIGGER iam_test_pause BEFORE UPDATE OF revoked_at ON core.session
                  FOR EACH ROW EXECUTE FUNCTION core.iam_test_pause()""")
        assert request(callback, 503, notification, "POST")["code"] == "AUTH_LOGOUT_UNAVAILABLE"
        assert sql("SELECT count(*) FROM core.oidc_logout_receipt") == "0"
        assert sql("SELECT count(*) FROM core.session WHERE revoked_at IS NULL") == "1"
        sql("DROP TRIGGER iam_test_pause ON core.session; DROP FUNCTION core.iam_test_pause()")
        request(callback, 200, notification, "POST")
        assert sql("SELECT count(*) FROM core.oidc_logout_receipt") == "1"
        assert sql("SELECT count(*) FROM core.session WHERE revoked_at IS NULL") == "0"
    with services(mode="manual"):
        request(callback, 400, notification, "POST")
        assert sql("SELECT count(*) FROM core.audit_log WHERE action='auth.sso.logout'") == "1"
        print("PG16 + mock OIDC: notification rollback, retry and persisted receipt across restart OK")

        # Local CLI isolated from directory-linked identities. Passwords are ephemeral and stdin-only.
        cli_env = {**common, **{k: v for k, v in env.items() if k.startswith("PG")},
                   **{k: v for k, v in os.environ.items() if k.startswith(("CARGO_", "RUSTUP_", "LINDERA_"))}}

        def manage(action, project="A", *, login_id="local-user", password=None, ok=True):
            result = subprocess.run(
                ["scripts/manage-local-user.sh", "--database", action, login_id, "IAM", project],
                input=(password or "") + "\n", env=cli_env, capture_output=True, text=True, cwd=ROOT,
            )
            assert (result.returncode == 0) == ok, (action, result.returncode)
            assert not password or password not in result.stdout + result.stderr
            if ok:
                assert "trace_id=" in result.stdout

        login_path = "/api/v1/auth/login"
        pwd = secrets.token_urlsafe(32)
        manage("create", password=pwd)
        manage("add", "B")
        manage("reset", password=secrets.token_urlsafe(32), ok=False)
        manage("remove", "B")
        manage("remove", ok=False)
        manage("deactivate", login_id="reader-2", ok=False)
        account = request(login_path, 200, {"login_id": "local-user", "password": pwd}, "POST")
        assert [m["role"] for m in account["memberships"]] == ["VIEWER"]
        assert request(history)["items"] == []
        request(history + "?scope=project", 403)
        uid = account["user_id"]
        sql(f"""INSERT INTO core.api_token(user_id,token_hash,name)
            VALUES ('{uid}',decode(replace(gen_random_uuid()::text,'-',''),'hex'),'fixture')""")
        pwd = secrets.token_urlsafe(32)
        manage("reset", password=pwd)
        assert sql(f"SELECT count(*) FROM core.api_token WHERE user_id='{uid}' AND revoked_at IS NULL") == "0"
        assert sql(f"SELECT count(*) FROM core.session WHERE user_id='{uid}' AND revoked_at IS NULL") == "0"
        request(login_path, 200, {"login_id": "local-user", "password": pwd}, "POST")
        manage("deactivate")
        assert sql(f"SELECT count(*) FROM core.session WHERE user_id='{uid}' AND revoked_at IS NULL") == "0"
        assert sql(f"SELECT NOT is_active AND password_hash IS NULL FROM core.app_user WHERE id='{uid}'") == "t"
        assert sql(f"""SELECT count(*) FROM core.audit_log WHERE target_id='{uid}' AND action LIKE 'local_user.%'
            AND actor_id='db:postgres' AND detail::text NOT LIKE '%argon2%' AND trace_id IS NOT NULL""") == "5"
        assert sql("SELECT count(*) FROM core.audit_log WHERE action='knowledge.retrieval_history.read'") == "1"
        manage("create", project="B", login_id="sole-owner", password=secrets.token_urlsafe(32))
        sql("""UPDATE core.project_member SET role='OWNER'
               WHERE user_id=(SELECT id FROM core.app_user WHERE login_id='sole-owner')""")
        manage("deactivate", project="B", login_id="sole-owner", ok=False)
        assert sql("SELECT is_active FROM core.app_user WHERE login_id='sole-owner'") == "t"
        print("PG16: audited onboarding, membership scope, private history, reset, last Owner and retirement OK")


def main():
    if not API.is_file():
        raise SystemExit("Set IAM_API_BIN to the locally built fumishiru-api binary")
    with tempfile.TemporaryDirectory(prefix="iam-pg16-") as tmp:
        work = Path(tmp)
        env = {k: os.environ[k] for k in ("HOME","PATH","LD_LIBRARY_PATH","LANG") if k in os.environ}
        env.update(PGHOST="127.0.0.1", PGPORT=str(port()), PGUSER="postgres", PGDATABASE="postgres",
                   PGDATA=str(work/"db"), MIGRATIONS_DIR=str(ROOT/"migrations"))
        env["PGPASSWORD"] = secrets.token_urlsafe(32)
        pw = work / "pw"
        pw.write_text(env["PGPASSWORD"] + "\n")
        run("initdb", "-U", "postgres", "--no-locale", "-E", "UTF8", "-A", "scram-sha-256", "--pwfile", str(pw), env=env)
        pw.unlink()
        run("pg_ctl", "-l", str(work/"pg.log"), "-o", f"-h 127.0.0.1 -c unix_socket_directories='' -p {env['PGPORT']}", "-w", "start", env=env)
        try:
            verify(work,env)
        finally:
            run("pg_ctl", "-m", "fast", "-w", "stop", env=env)


if __name__ == "__main__":
    main()

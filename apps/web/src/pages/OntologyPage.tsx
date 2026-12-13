import { useEffect, useRef, useState } from "react";
import { Link, useBlocker, useParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { OntologyMatrix } from "../components/OntologyMatrix";
import { ErrorNotice, Modal } from "../components/ui";
import {
  ApiError,
  createOntologyDraft,
  discardOntologyDraft,
  listOntologyVersions,
  deleteOntologyEntityType,
  deleteOntologyRelationType,
  getOntology,
  publishOntology,
  upsertOntologyEntityType,
  upsertOntologyRelationType,
} from "../lib/api";
import type {
  Me,
  Membership,
  OntologyResponse,
  OntologyVersionListResponse,
} from "../lib/types";
import { PROJECTED_TYPES } from "../lib/types";
import { useT } from "../i18n";

function changedNames<T extends {name: string}>(previous: T[], current: T[]) {
  const old = new Map(previous.map((item) => [item.name, JSON.stringify(item)]));
  const next = new Map(current.map((item) => [item.name, JSON.stringify(item)]));
  return [...new Set([...old.keys(), ...next.keys()])].filter((key) => old.get(key) !== next.get(key))
    .map((key) => (!old.has(key) ? "+ " : !next.has(key) ? "− " : "Δ ") + key);
}

export function OntologyPage({
  me,
  membership,
  onLoggedOut,
}: {
  me: Me;
  membership: Membership;
  onLoggedOut: () => void;
}) {
  const { t } = useT();
  const { pid = "" } = useParams();
  const [ontology, setOntology] = useState<OntologyResponse | null>(null);
  const [version, setVersion] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [draft, setDraft] = useState<OntologyResponse | null>(null);
  const [typeName, setTypeName] = useState("");
  const [typeDisplay, setTypeDisplay] = useState("");
  const [typeParent, setTypeParent] = useState("");
  const [relationName, setRelationName] = useState("");
  const [relationDisplay, setRelationDisplay] = useState("");
  const [relationSource, setRelationSource] = useState("");
  const [relationTarget, setRelationTarget] = useState("");
  const [relationCardinality, setRelationCardinality] = useState("N:M");
  // 編集中の行。名前はキーなので変更させない（変えたいときは追加＋削除）。
  const [editingType, setEditingType] = useState<string | null>(null);
  const [editingRelation, setEditingRelation] = useState<string | null>(null);
  const [versions, setVersions] = useState<OntologyVersionListResponse["items"]>([]);
  const [baseVersion, setBaseVersion] = useState("");
  const [view, setView] = useState<"list" | "matrix">("list");
  const [typeFilter, setTypeFilter] = useState("");

  const etag = draft && "draft_etag" in draft && typeof draft.draft_etag === "string" ? draft.draft_etag : "";
  const conflict = error instanceof ApiError && error.status === 409;
  const locked = busy || conflict || !etag;
  const originalType = draft?.entity_types.find((row) => row.name === editingType);
  const originalRelation = draft?.relation_types.find((row) => row.name === editingRelation);
  const typeDirty = typeName !== (originalType?.name ?? "")
    || typeDisplay !== (originalType?.display_name_ja ?? "")
    || typeParent !== (originalType?.parent_type ?? "");
  const relationDirty = relationName !== (originalRelation?.name ?? "")
    || relationDisplay !== (originalRelation?.display_name_ja ?? "")
    || relationSource !== (originalRelation?.source_types.join(", ") ?? "")
    || relationTarget !== (originalRelation?.target_types.join(", ") ?? "")
    || relationCardinality !== (originalRelation?.cardinality ?? "N:M");
  const dirty = typeDirty || relationDirty;
  const navigation = useBlocker(dirty);
  const duplicateType = !editingType && draft?.entity_types.some((row) => row.name === typeName.trim());
  const duplicateRelation = !editingRelation && draft?.relation_types.some((row) => row.name === relationName.trim());
  const loadId = useRef(0);

  useEffect(() => {
    if (!dirty) return;
    function leaving(event: BeforeUnloadEvent) {
      event.preventDefault();
      event.returnValue = true;
    }
    // Sign-out clears the session before a router navigation can be blocked.
    function signingOut(event: MouseEvent) {
      if (event.defaultPrevented || !(event.target instanceof Element) || !event.target.closest(".topbar-logout")) return;
      if (!window.confirm(t("ontology.loseInput"))) {
        event.preventDefault();
        event.stopPropagation();
      }
    }
    window.addEventListener("beforeunload", leaving);
    document.addEventListener("click", signingOut, true);
    return () => {
      window.removeEventListener("beforeunload", leaving);
      document.removeEventListener("click", signingOut, true);
    };
  }, [dirty, t]);

  const changes = draft && ontology ? [
    ...changedNames(ontology.entity_types, draft.entity_types),
    ...changedNames(ontology.relation_types, draft.relation_types),
  ] : [];

  async function discard() {
    if (!draft || !window.confirm(t("ontology.discardConfirm"))) return;
    setBusy(true);
    try {
      await discardOntologyDraft(pid, etag);
      setDraft(null);
      setNotice(null);
      cancelEdit();
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function load() {
    const id = ++loadId.current;
    try {
      // Refresh the published version and the version selector together,
      // including after publish and discard. Ignore an older in-flight read.
      const [published, list] = await Promise.all([getOntology(pid), listOntologyVersions(pid)]);
      if (id !== loadId.current) return;
      setOntology(published);
      setVersions(list.items.filter((item) => item.status !== "DRAFT"));
      setError(null);
    } catch (cause) {
      if (id === loadId.current) setError(cause);
    }
  }

  useEffect(() => {
    void load();
    return () => { loadId.current++; };
  }, [pid]);

  async function openDraft() {
    setBusy(true);
    setError(null);
    try {
      const updated = await createOntologyDraft(pid, baseVersion || null);
      cancelEdit();
      setDraft(updated);
      setNotice(null);
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function addType() {
    if (locked || duplicateType || !typeName.trim() || !typeDisplay.trim()) return;
    setBusy(true);
    setError(null);
    try {
      // name は大文字始まりの英数字。サーバーでも検証するが、入力時に落とす。
      const updated = await upsertOntologyEntityType(pid, etag, {
        name: typeName.trim(),
        display_name_ja: typeDisplay.trim(),
        parent_type: typeParent.trim() ? typeParent.trim() : null,
        is_abstract: originalType?.is_abstract ?? false,
        properties_schema: originalType?.properties_schema ?? {},
      }, editingType === null);
      setDraft(updated);
      cancelType();
      setNotice(t(editingType ? "ontology.update" : "ontology.addType"));
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function removeType(name: string) {
    setBusy(true);
    setError(null);
    try {
      setDraft(await deleteOntologyEntityType(pid, etag, name));
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  function editType(type: OntologyResponse["entity_types"][number]) {
    if (typeDirty && !window.confirm(t("ontology.loseInput"))) return;
    setEditingType(type.name);
    setTypeName(type.name);
    setTypeDisplay(type.display_name_ja);
    setTypeParent(type.parent_type ?? "");
  }

  function editRelation(type: OntologyResponse["relation_types"][number]) {
    if (relationDirty && !window.confirm(t("ontology.loseInput"))) return;
    setEditingRelation(type.name);
    setRelationName(type.name);
    setRelationDisplay(type.display_name_ja);
    setRelationSource(type.source_types.join(", "));
    setRelationTarget(type.target_types.join(", "));
    setRelationCardinality(type.cardinality);
  }

  function cancelEdit() {
    cancelType();
    cancelRelation();
    setBaseVersion("");
  }

  function cancelType() {
    setEditingType(null);
    setTypeName("");
    setTypeDisplay("");
    setTypeParent("");
  }

  function cancelRelation() {
    setEditingRelation(null);
    setRelationName("");
    setRelationDisplay("");
    setRelationSource("");
    setRelationTarget("");
    setRelationCardinality("N:M");
  }

  async function addRelation() {
    if (locked || duplicateRelation || !relationName.trim() || !relationDisplay.trim()) return;
    // カンマ（と読点）区切り。空なら `*`（任意の型）として送る。
    const split = (value: string) =>
      value
        .split(/[,、]/)
        .map((item) => item.trim())
        .filter(Boolean);
    const source = split(relationSource);
    const target = split(relationTarget);
    setBusy(true);
    setError(null);
    try {
      setDraft(
        await upsertOntologyRelationType(pid, etag, {
          name: relationName.trim(),
          display_name_ja: relationDisplay.trim(),
          source_types: source.length > 0 ? source : ["*"],
          target_types: target.length > 0 ? target : ["*"],
          cardinality: relationCardinality,
          is_transitive: originalRelation?.is_transitive ?? false,
          properties_schema: originalRelation?.properties_schema ?? {},
        }, editingRelation === null),
      );
      cancelRelation();
      setNotice(t(editingRelation ? "ontology.update" : "ontology.addRelation"));
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function removeRelation(name: string) {
    setBusy(true);
    setError(null);
    try {
      setDraft(await deleteOntologyRelationType(pid, etag, name));
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function publishDraft() {
    if (locked || dirty || editingType || editingRelation) return;
    setBusy(true);
    setError(null);
    try {
      const published = await publishOntology(pid, version.trim(), true, etag);
      setVersion("");
      cancelEdit();
      setNotice(t("ontology.published", { version: published.version }));
      setDraft(null);
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  async function publish() {
    if (!version.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const published = await publishOntology(pid, version.trim());
      setNotice(t("ontology.published", { version: published.version }));
      setVersion("");
      setBaseVersion("");
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  return (
    <AppShell me={me} project={membership} active="graph" onLoggedOut={onLoggedOut}>
      {navigation.state === "blocked" && <Modal title={t("ontology.loseInput")} onClose={navigation.reset}>
        <p>{t("ontology.unsaved")}</p>
        <div className="row row-end">
          <button className="btn" onClick={navigation.reset}>{t("common.cancel")}</button>
          <button className="btn btn-danger" onClick={navigation.proceed}>{t("ontology.leave")}</button>
        </div>
      </Modal>}
      <div className="page-head">
        <div>
          <h1 className="page-title">{t("ontology.title")}</h1>
          <p className="page-subtitle">{t("ontology.subtitle")}</p>
        </div>
        <Link className="btn btn-sm" to={`/projects/${membership.project_id}/graph`}>
          {t("graph.title")}
        </Link>
      </div>

      {conflict ? <div className="page-error" role="alert">
        {t("ontology.conflict")}
        <button className="btn btn-sm" onClick={() => window.location.reload()}>{t("ontology.reload")}</button>
      </div> : error ? <div className="page-error"><ErrorNotice error={error} onRetry={() => void load()} /></div> : null}

      <div className="panel panel-body stack section-gap">
        <div className="row row-wrap">
          {ontology ? (
            <>
              <span className="chip chip-accent">{t("ontology.version")}: {ontology.version}</span>
              <span className="chip">{ontology.status}</span>
              <span className="chip num">
                {t("ontology.entityTypes")}: {ontology.entity_types.length}
              </span>
              <span className="chip num">
                {t("ontology.relationTypes")}: {ontology.relation_types.length}
              </span>
            </>
          ) : null}
        </div>
        <p className="muted">{t("ontology.projection")}</p>
        {membership.role === "OWNER" && <div className="filters">
          <input
            className="input"
            maxLength={40}
            aria-label={t("ontology.publishVersion")}
            placeholder={t("ontology.publishVersion")}
            disabled={busy}
            value={version}
            onChange={(event) => setVersion(event.target.value)}
          />
          <button className="btn btn-primary" onClick={() => void publish()} disabled={busy || !!draft || !version.trim()}>
            {t("ontology.publish")}
          </button>
          <select
            className="input"
            disabled={busy || !!draft}
            value={baseVersion}
            onChange={(event) => setBaseVersion(event.target.value)}
            title={t("ontology.base")}
          >
            <option value="">{t("ontology.base")}: {t("ontology.version")}</option>
            {versions.map((item) => (
              <option key={item.id} value={item.id}>
                {item.version} ({item.status})
              </option>
            ))}
          </select>
          <button className="btn btn-sm" onClick={() => void openDraft()} disabled={busy || !!draft || !ontology}>
            {t("ontology.editDraft")}
          </button>
          {notice ? <span className="chip">{notice}</span> : null}
        </div>}
        {draft ? (
          <div className="stack-sm">
            <div className="row row-wrap">
              <span className="chip chip-warn">
                {t("ontology.draft")}: {draft.version}
              </span>
              {draft.based_on ? (
                <span className="chip">
                  {t("ontology.basedOn")}:{" "}
                  {versions.find((item) => item.id === draft.based_on)?.version ??
                    draft.based_on.slice(0, 8)}
                </span>
              ) : null}
              <span>{t("ontology.changeSummary")}: {changes.length} · {changes.join(" / ") || "—"}</span>
              <button className="btn btn-primary btn-sm" onClick={() => void publishDraft()} disabled={locked || dirty || !!editingType || !!editingRelation}>
                {t("ontology.publishDraft")}
              </button>
              <button className="btn btn-ghost btn-sm" disabled={locked} onClick={() => void discard()}>
                {t("ontology.discard")}
              </button>
              <button className="btn btn-ghost btn-sm" disabled={busy} onClick={() => {
                if (dirty && !window.confirm(t("ontology.loseInput"))) return;
                cancelEdit();
                setDraft(null);
                setNotice(null);
              }}>
                {t("ontology.closeDraft")}
              </button>
            </div>
            <p className="muted m-0">{t("ontology.draftHint")}</p>
            {dirty && <p role="status" className="page-notice">{t("ontology.unsaved")}</p>}
            <div className="filters">
              <input
                className="input"
                placeholder={t("ontology.name")}
                value={typeName}
                // 名前はキー。変えると「別の型を作って古いのを消す」になるので、
                // 編集中は固定する。
                disabled={busy || editingType !== null}
                aria-invalid={duplicateType || undefined}
                onChange={(event) => setTypeName(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.displayName")}
                disabled={busy}
                value={typeDisplay}
                onChange={(event) => setTypeDisplay(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.parent")}
                disabled={busy}
                value={typeParent}
                onChange={(event) => setTypeParent(event.target.value)}
              />
              <button className="btn btn-primary" onClick={() => void addType()} disabled={locked || duplicateType || !typeName.trim() || !typeDisplay.trim()}>
                {editingType ? t("ontology.update") : t("ontology.addType")}
              </button>
              {duplicateType && <span role="alert">{t("ontology.duplicate")}</span>}
              {editingType || typeDirty ? (
                <button className="btn btn-ghost" disabled={busy} onClick={cancelType}>
                  {t("ontology.cancel")}
                </button>
              ) : null}
            </div>
            <div className="filters">
              <input
                className="input"
                placeholder={t("ontology.name")}
                value={relationName}
                disabled={busy || editingRelation !== null}
                aria-invalid={duplicateRelation || undefined}
                onChange={(event) => setRelationName(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.displayName")}
                disabled={busy}
                value={relationDisplay}
                onChange={(event) => setRelationDisplay(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.sourceTypes")}
                disabled={busy}
                value={relationSource}
                onChange={(event) => setRelationSource(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.targetTypes")}
                disabled={busy}
                value={relationTarget}
                onChange={(event) => setRelationTarget(event.target.value)}
              />
              <select
                className="input"
                disabled={busy}
                value={relationCardinality}
                onChange={(event) => setRelationCardinality(event.target.value)}
              >
                <option value="N:M">N:M</option>
                <option value="1:N">1:N</option>
                <option value="N:1">N:1</option>
                <option value="1:1">1:1</option>
              </select>
              <button className="btn" onClick={() => void addRelation()} disabled={locked || duplicateRelation || !relationName.trim() || !relationDisplay.trim()}>
                {editingRelation ? t("ontology.update") : t("ontology.addRelation")}
              </button>
              {duplicateRelation && <span role="alert">{t("ontology.duplicate")}</span>}
              {editingRelation || relationDirty ? (
                <button className="btn btn-ghost" disabled={busy} onClick={cancelRelation}>
                  {t("ontology.cancel")}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}
      </div>

      {ontology ? (
        <div className="graph-layout">
          <div className="panel">
            <div className="panel-head">
              <span className="panel-title">{t("ontology.entityTypes")}</span>
              <div className="row">
                <input
                  className="input input-sm"
                  placeholder={t("ontology.filter")}
                  value={typeFilter}
                  onChange={(event) => setTypeFilter(event.target.value)}
                />
                <button
                  className={`btn btn-sm${view === "list" ? " btn-primary" : " btn-ghost"}`}
                  onClick={() => setView("list")}
                >
                  {t("ontology.list")}
                </button>
                <button
                  className={`btn btn-sm${view === "matrix" ? " btn-primary" : " btn-ghost"}`}
                  onClick={() => setView("matrix")}
                >
                  {t("ontology.matrix")}
                </button>
              </div>
            </div>
            {view === "matrix" ? (
              <div className="panel-body">
                <OntologyMatrix
                  types={(draft ?? ontology).entity_types}
                  relations={(draft ?? ontology).relation_types}
                  filter={typeFilter}
                  // 編集中だけ「押したセルを関係型フォームへ」流し込む。
                  onPick={
                    draft && !locked
                      ? (source, target) => {
                          if ((relationSource || relationTarget) && (source !== relationSource || target !== relationTarget)
                            && !window.confirm(t("ontology.replaceEndpoints"))) return;
                          setRelationSource(source);
                          setRelationTarget(target);
                          setNotice(t("ontology.matrixPicked"));
                        }
                      : undefined
                  }
                />
              </div>
            ) : (
            <div className="table-wrap">
              <table className="data">
                <thead>
                  <tr>
                    <th>{t("ontology.name")}</th>
                    <th>{t("ontology.displayName")}</th>
                    <th>{t("ontology.parent")}</th>
                    {draft ? <th /> : null}
                  </tr>
                </thead>
                <tbody>
                  {(draft ?? ontology).entity_types.map((type) => (
                    <tr key={type.name}>
                      <td className="mono">{type.name}</td>
                      <td>{type.display_name_ja} <span className="chip">
                        {t(PROJECTED_TYPES.has(type.name) ? "ontology.projected" : "ontology.definition")}
                      </span></td>
                      <td>{type.parent_type ?? "-"}</td>
                      {draft ? (
                        <td>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => editType(type)}
                            disabled={locked || PROJECTED_TYPES.has(type.name)}
                          >
                            {t("ontology.edit")}
                          </button>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => void removeType(type.name)}
                            disabled={locked || dirty || !!editingType || !!editingRelation || PROJECTED_TYPES.has(type.name)}
                          >
                            {t("ontology.deleteType")}
                          </button>
                        </td>
                      ) : null}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            )}
          </div>

          <div className="panel">
            <div className="panel-head">
              <span className="panel-title">{t("ontology.relationTypes")}</span>
            </div>
            <div className="table-wrap">
              <table className="data">
                <thead>
                  <tr>
                    <th>{t("ontology.name")}</th>
                    <th>{t("ontology.displayName")}</th>
                    <th>{t("ontology.cardinality")}</th>
                    <th>{t("ontology.sourceTypes")}</th>
                    {draft ? <th /> : null}
                  </tr>
                </thead>
                <tbody>
                  {(draft ?? ontology).relation_types.map((type) => (
                    <tr key={type.name}>
                      <td className="mono">{type.name}</td>
                      <td>{type.display_name_ja} <span className="chip">
                        {t(type.name === "CONTAINS" ? "ontology.projected" : "ontology.definition")}
                      </span></td>
                      <td>{type.cardinality}</td>
                      <td className="mono">
                        {type.source_types.join(",")} → {type.target_types.join(",")}
                      </td>
                      {draft ? (
                        <td>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => editRelation(type)}
                            disabled={locked || ["CONTAINS", "REFERENCES"].includes(type.name)}
                          >
                            {t("ontology.edit")}
                          </button>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => void removeRelation(type.name)}
                            disabled={locked || dirty || !!editingType || !!editingRelation || ["CONTAINS", "REFERENCES"].includes(type.name)}
                          >
                            {t("ontology.deleteType")}
                          </button>
                        </td>
                      ) : null}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      ) : null}
    </AppShell>
  );
}

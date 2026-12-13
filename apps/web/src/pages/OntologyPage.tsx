import { useEffect, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { OntologyMatrix } from "../components/OntologyMatrix";
import { ErrorNotice } from "../components/ui";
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
    try {
      setOntology(await getOntology(pid));
      setError(null);
    } catch (cause) {
      setError(cause);
    }
  }

  useEffect(() => {
    void load();
    // 基底にできる版を読む。DRAFT は除く（編集中の版を基底にはしない）。
    void listOntologyVersions(pid)
      .then((response) =>
        setVersions(response.items.filter((item) => item.status !== "DRAFT")),
      )
      .catch(() => setVersions([]));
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
    if (!typeName.trim() || !typeDisplay.trim()) return;
    setBusy(true);
    setError(null);
    try {
      // name は大文字始まりの英数字。サーバーでも検証するが、入力時に落とす。
      const updated = await upsertOntologyEntityType(pid, etag, {
        name: typeName.trim(),
        display_name_ja: typeDisplay.trim(),
        parent_type: typeParent.trim() ? typeParent.trim() : null,
        is_abstract: draft?.entity_types.find((row) => row.name === editingType)?.is_abstract ?? false,
        properties_schema: draft?.entity_types.find((row) => row.name === editingType)?.properties_schema ?? {},
      });
      setDraft(updated);
      setTypeName("");
      setTypeDisplay("");
      setTypeParent("");
      setEditingType(null);
      setNotice(t("ontology.addType"));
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
    setEditingType(type.name);
    setTypeName(type.name);
    setTypeDisplay(type.display_name_ja);
    setTypeParent(type.parent_type ?? "");
  }

  function editRelation(type: OntologyResponse["relation_types"][number]) {
    setEditingRelation(type.name);
    setRelationName(type.name);
    setRelationDisplay(type.display_name_ja);
    setRelationSource(type.source_types.join(", "));
    setRelationTarget(type.target_types.join(", "));
    setRelationCardinality(type.cardinality);
  }

  function cancelEdit() {
    setEditingType(null);
    setEditingRelation(null);
    setTypeName("");
    setTypeDisplay("");
    setTypeParent("");
    setRelationName("");
    setRelationDisplay("");
    setRelationSource("");
    setRelationTarget("");
    setRelationCardinality("N:M");
  }

  async function addRelation() {
    if (!relationName.trim() || !relationDisplay.trim()) return;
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
          is_transitive: draft?.relation_types.find((row) => row.name === editingRelation)?.is_transitive ?? false,
        }),
      );
      setRelationName("");
      setRelationDisplay("");
      setRelationSource("");
      setRelationTarget("");
      setRelationCardinality("N:M");
      setEditingRelation(null);
      setNotice(t("ontology.addRelation"));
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
      await load();
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  }

  return (
    <AppShell me={me} project={membership} active="graph" onLoggedOut={onLoggedOut}>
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
            value={version}
            onChange={(event) => setVersion(event.target.value)}
          />
          <button className="btn btn-primary" onClick={() => void publish()} disabled={busy || !!draft || !version.trim()}>
            {t("ontology.publish")}
          </button>
          <select
            className="input"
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
          <button className="btn btn-sm" onClick={() => void openDraft()} disabled={busy}>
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
              <button className="btn btn-primary btn-sm" onClick={() => void publishDraft()} disabled={busy || conflict || !etag || !!editingType || !!editingRelation}>
                {t("ontology.publishDraft")}
              </button>
              <button className="btn btn-ghost btn-sm" disabled={busy || conflict || !etag} onClick={() => void discard()}>
                {t("ontology.discard")}
              </button>
              <button className="btn btn-ghost btn-sm" disabled={busy} onClick={() => { cancelEdit(); setDraft(null); }}>
                {t("ontology.closeDraft")}
              </button>
            </div>
            <p className="muted m-0">{t("ontology.draftHint")}</p>
            <div className="filters">
              <input
                className="input"
                placeholder={t("ontology.name")}
                value={typeName}
                // 名前はキー。変えると「別の型を作って古いのを消す」になるので、
                // 編集中は固定する。
                disabled={editingType !== null}
                onChange={(event) => setTypeName(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.displayName")}
                value={typeDisplay}
                onChange={(event) => setTypeDisplay(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.parent")}
                value={typeParent}
                onChange={(event) => setTypeParent(event.target.value)}
              />
              <button className="btn btn-primary" onClick={() => void addType()} disabled={busy}>
                {editingType ? t("ontology.update") : t("ontology.addType")}
              </button>
              {editingType ? (
                <button className="btn btn-ghost" onClick={cancelEdit}>
                  {t("ontology.cancel")}
                </button>
              ) : null}
            </div>
            <div className="filters">
              <input
                className="input"
                placeholder={t("ontology.name")}
                value={relationName}
                disabled={editingRelation !== null}
                onChange={(event) => setRelationName(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.displayName")}
                value={relationDisplay}
                onChange={(event) => setRelationDisplay(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.sourceTypes")}
                value={relationSource}
                onChange={(event) => setRelationSource(event.target.value)}
              />
              <input
                className="input"
                placeholder={t("ontology.targetTypes")}
                value={relationTarget}
                onChange={(event) => setRelationTarget(event.target.value)}
              />
              <select
                className="input"
                value={relationCardinality}
                onChange={(event) => setRelationCardinality(event.target.value)}
              >
                <option value="N:M">N:M</option>
                <option value="1:N">1:N</option>
                <option value="N:1">N:1</option>
                <option value="1:1">1:1</option>
              </select>
              <button className="btn" onClick={() => void addRelation()} disabled={busy}>
                {editingRelation ? t("ontology.update") : t("ontology.addRelation")}
              </button>
              {editingRelation ? (
                <button className="btn btn-ghost" onClick={cancelEdit}>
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
                    draft
                      ? (source, target) => {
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
                            disabled={busy || PROJECTED_TYPES.has(type.name)}
                          >
                            {t("ontology.edit")}
                          </button>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => void removeType(type.name)}
                            disabled={busy || PROJECTED_TYPES.has(type.name)}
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
                            disabled={busy || ["CONTAINS", "REFERENCES"].includes(type.name)}
                          >
                            {t("ontology.edit")}
                          </button>
                          <button
                            className="btn btn-ghost btn-sm"
                            onClick={() => void removeRelation(type.name)}
                            disabled={busy || ["CONTAINS", "REFERENCES"].includes(type.name)}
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

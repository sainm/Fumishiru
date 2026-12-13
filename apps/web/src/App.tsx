import { useEffect, useState } from "react";
import { Navigate, Route, Routes, useParams } from "react-router-dom";
import { useT } from "./i18n";
import { me as fetchMe } from "./lib/api";
import type { Me } from "./lib/types";
import { LoginPage } from "./pages/LoginPage";
import { ProjectsPage } from "./pages/ProjectsPage";
import { DocumentsPage } from "./pages/DocumentsPage";
import { DocumentPage } from "./pages/DocumentPage";
import { SearchPage } from "./pages/SearchPage";
import { ChunkExplorerPage } from "./pages/ChunkExplorerPage";
import { IndexesPage } from "./pages/IndexesPage";
import { GraphPage } from "./pages/GraphPage";
import { OntologyPage } from "./pages/OntologyPage";
import { SecurityPage } from "./pages/SecurityPage";
import { UsersPage } from "./pages/UsersPage";

export default function App() {
  const [me, setMe] = useState<Me | null>(null);
  const [loading, setLoading] = useState(true);
  const { t } = useT();

  useEffect(() => {
    fetchMe()
      .then(setMe)
      .catch(() => setMe(null))
      .finally(() => setLoading(false));
  }, []);

  if (loading) {
    return (
      <div className="auth-screen">
        <div className="panel panel-body stack splash-panel">
          <div className="skeleton skeleton-60" />
          <div className="skeleton skeleton-90" />
          <span className="faint">{t("common.loading")}</span>
        </div>
      </div>
    );
  }

  const onLoggedOut = () => {
    setMe(null);
  };

  return (
    <Routes>
      <Route
        path="/login"
        element={me ? <Navigate to="/" replace /> : <LoginPage onLogin={setMe} />}
      />
      <Route
        path="/"
        element={
          me ? <ProjectsPage me={me} onLoggedOut={onLoggedOut} /> : <Navigate to="/login" replace />
        }
      />
      <Route
        path="/security"
        element={
          me ? <SecurityPage me={me} onLoggedOut={onLoggedOut} /> : <Navigate to="/login" replace />
        }
      />
      <Route
        path="/users"
        element={
          me ? <UsersPage me={me} onLoggedOut={onLoggedOut} /> : <Navigate to="/login" replace />
        }
      />
      <Route path="/projects/:pid/documents" element={<DocumentsRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route
        path="/projects/:pid/documents/:did"
        element={<DocumentRoute me={me} onLoggedOut={onLoggedOut} />}
      />
      <Route
        path="/projects/:pid/documents/:did/explorer"
        element={<ExplorerRoute me={me} onLoggedOut={onLoggedOut} />}
      />
      <Route path="/projects/:pid/indexes" element={<IndexesRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/graph" element={<GraphRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/ontology" element={<OntologyRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="/projects/:pid/search" element={<SearchRoute me={me} onLoggedOut={onLoggedOut} />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  );
}

function DocumentsRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <DocumentsPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function DocumentRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "", did = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <DocumentPage key={pid + ":" + did} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function ExplorerRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <ChunkExplorerPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function IndexesRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <IndexesPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function GraphRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <GraphPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function OntologyRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <OntologyPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

function SearchRoute({ me, onLoggedOut }: { me: Me | null; onLoggedOut: () => void }) {
  const { pid = "" } = useParams();
  if (!me) return <Navigate to="/login" replace />;
  const membership = me.memberships.find((item) => item.project_id === pid);
  if (!membership) return <Navigate to="/" replace />;
  return <SearchPage key={pid} me={me} membership={membership} onLoggedOut={onLoggedOut} />;
}

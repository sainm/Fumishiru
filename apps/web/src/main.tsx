import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createBrowserRouter, RouterProvider } from "react-router-dom";
import "./i18n";
import "./styles.css";
import App from "./App";

const root = document.getElementById("root");
if (!root) throw new Error("root element is missing");

// Use the router's history transitions for unsaved edits, including Back
// and Forward. A click listener cannot prevent an in-app POP transition.
const router = createBrowserRouter([{ path: "*", element: <App /> }]);

createRoot(root).render(
  <StrictMode>
    <RouterProvider router={router} />
  </StrictMode>,
);

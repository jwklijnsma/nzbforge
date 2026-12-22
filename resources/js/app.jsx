import { createInertiaApp } from "@inertiajs/react";
import { createRoot } from "react-dom/client";
import App from "./pages/App.jsx";

createInertiaApp({
  resolve: () => App,
  setup({ el, App: Inertia, props }) {
    createRoot(el).render(<Inertia {...props} />);
  },
});

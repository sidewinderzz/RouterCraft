import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { Boundary } from "./components/Boundary";
import "./styles.css";
import { applyCachedTheme } from "./theme";

applyCachedTheme();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Boundary what="The screen" look="window">
      <App />
    </Boundary>
  </StrictMode>,
);

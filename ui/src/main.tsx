import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { Boundary } from "./components/Boundary";
import { WindowFrame } from "./components/WindowFrame";
import { fitSmallScreen } from "./small-screen";
import "./styles.css";
import { applyCachedTheme } from "./theme";

applyCachedTheme();
fitSmallScreen();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <WindowFrame />
    <Boundary what="The screen" look="window">
      <App />
    </Boundary>
  </StrictMode>,
);

// The macro list, shared so the 3D view's right-click menu can offer the ones picked for it.
import { useSyncExternalStore } from "react";
import type { Macro } from "../api/types";

let list: Macro[] = [];
const subs = new Set<() => void>();
export const setMacroList = (l: Macro[]) => {
  list = l;
  subs.forEach((s) => s());
};
export const useMacroList = () =>
  useSyncExternalStore(
    (cb) => {
      subs.add(cb);
      return () => void subs.delete(cb);
    },
    () => list,
  );

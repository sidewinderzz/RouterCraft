// What the CAM page's files and toolpaths are called. Plain functions, so the tests can use them.

/** "pocket_toolpath" (Carbide Create's name for it) and "pocket" are the same kind. */
export const kindOf = (t: string) => t.replace(/_toolpath$/, "");

const ENDINGS = /\.(dxf|svg|c2d|step|stp|gcam|json|nc)$/i;
/** A job's name without the ending of the file it came from. Only a known one: "Slot 1.5 in"
 *  stays whole. The backend's `camjobs::stem` does the same. */
export const stemOf = (name: string) => name.replace(ENDINGS, "");
/** ...as a file name that every system takes. */
export const fileStem = (name: string) => stemOf(name).replace(/[<>:"/\\|?*\u0000-\u001f]/g, "_").trim() || "Job";
export const extOf = (name: string) => (name.includes(".") ? name.split(".").pop()!.toLowerCase() : "");

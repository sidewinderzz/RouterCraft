// What RouterCraft opens, and how to name files so a zip or a pick of several files does the right thing.
import { Info } from "./ui";

export const IMPORT_HELP_TEXT =
  "Files RouterCraft opens: G-code (.nc .gcode .ngc .tap .gc .cnc .txt .g), Carbide Create (.c2d), drawings for CAM (.dxf .svg .step .stp), and zips. " +
  "Several G-code files or a zip run one after another: start names with numbers (1-pocket.nc, 2-profile.nc) to set the order, otherwise a zip keeps its own order. " +
  "A STEP model named stock.step (or stock.stp) in the zip, or picked with the G-code, paints the stock: color its top faces in CAD and export STEP AP214 or AP242. Its front-left corner goes on the stock's front-left corner. On the CAM page, importing stock.step sets the job's stock size and paint. " +
  "A zip is a project: nothing in it is left out. README.md or SETUP_SHEET.md is the main notes, shown first on the Notes tab; other .md files (and anything in notes/) are listed beside it. " +
  "PDFs, pictures, .svg and .dxf (and anything in references/) are references you can view; .gcam files open on the CAM page; any other file is listed so you can open or save it. " +
  "An optional project.json names the order and roles: name, notes, jobs, stock, cam, references, skip, titles.";

const MANIFEST_EXAMPLE = `{
  "name": "Oak tray v2",
  "notes": ["SETUP_SHEET.md", "notes/hold-down.md"],
  "jobs": ["1_corner_pocket.nc", "2_corner_text.nc"],
  "stock": "stock.step",
  "references": ["blank_layout_print.pdf"],
  "skip": ["old_profile.nc"],
  "titles": { "SETUP_SHEET.md": "Setup" }
}`;

export function ImportHelp() {
  return (
    <Info text={IMPORT_HELP_TEXT}>
      <b>Files RouterCraft opens</b>
      <ul style={{ margin: "4px 0 0 16px", padding: 0 }}>
        <li>G-code: .nc .gcode .ngc .tap .gc .cnc .txt .g</li>
        <li>Carbide Create: .c2d</li>
        <li>Drawings for CAM: .dxf .svg .step .stp</li>
        <li>A zip, or several files at once: the G-code runs one after another. Number the names (1-pocket.nc, 2-profile.nc) to set the order.</li>
        <li><b>stock.step</b> (or stock.stp) in the zip or picked with the G-code paints the stock. Color its top faces in CAD, export STEP AP214 or AP242. Front-left corner goes on the stock's front-left corner.</li>
        <li>On the CAM page, importing stock.step sets the job's stock size and paint instead of adding a design.</li>
      </ul>
      <b style={{ display: "block", marginTop: 8 }}>A zip is a project</b>
      <ul style={{ margin: "4px 0 0 16px", padding: 0 }}>
        <li>Nothing is left out. Its notes and files are on the <b>Notes</b> tab at the top, and they stay while the jobs run.</li>
        <li><b>README.md</b> or <b>SETUP_SHEET.md</b> is the main notes, shown first. Other .md files, and anything in a <b>notes/</b> folder, are more tabs. Checklists (- [ ] step) can be ticked.</li>
        <li>PDFs, pictures, .svg and .dxf, and anything in a <b>references/</b> folder, are references you can view. A note can show a picture in the zip: ![view](4way_player_views.png).</li>
        <li><b>.gcam</b> files open on the CAM page. Any other file is listed so you can open it with its program or save it.</li>
        <li>An optional <b>project.json</b> sets the order and roles. Every key is optional:</li>
      </ul>
      <pre className="mono small" style={{ margin: "4px 0 0", whiteSpace: "pre", overflowX: "auto" }}>{MANIFEST_EXAMPLE}</pre>
    </Info>
  );
}

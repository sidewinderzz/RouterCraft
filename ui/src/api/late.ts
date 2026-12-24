// What may still go out when this screen has lost touch with RouterCraft (browser, or a RouterCraft server
// on the network): reading, saving and stopping. Anything else could move the machine long after
// it was pressed, so it is refused. The backend checks the same two lists (late.rs in
// gantry-core; tests/settings.test.ts compares them).
export const HARMLESS_STARTS = ["agent_", "c2d_", "cam_", "fw_", "get_", "joblog_", "macros_", "pendant_", "prefs_", "resume_", "screws_", "toollib_"];
export const HARMLESS = [
  "bitsetter_state", "build_info", "calib_square_solve", "calib_status", "calib_steps_solve", "connect", "disconnect", "halt", "job_export", "job_origin", "job_pause", "job_restore",
  "job_stop", "job_text", "job_unload", "jog_alive", "jog_floor", "jog_stop", "level_cancel", "level_preview", "level_status", "list_ports", "live_list", "load_job",
  "recover_dismiss", "refresh", "snapshot", "stock_paint_step", "tools_list",
];

export function harmless(cmd: string, args: Record<string, unknown>): boolean {
  if (cmd === "realtime") return ["feed_hold", "jog_cancel", "reset", "status"].includes(String(args.op));
  if (cmd === "tool_run") return ["heightmap", "screw_check"].includes(String(args.id));
  return HARMLESS.includes(cmd) || HARMLESS_STARTS.some((s) => cmd.startsWith(s));
}

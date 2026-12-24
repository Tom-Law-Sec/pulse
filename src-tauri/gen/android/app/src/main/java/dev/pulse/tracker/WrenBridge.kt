package dev.pulse.tracker

/**
 * Wren's messages through Rust (`wren_bridge.rs`): all HTTP to the hub stays in Rust, pinned.
 * Each call returns JSON: {"ok":true,...} or {"ok":false,"err":"auth|pin|offline|hub|stopped"}.
 */
object WrenBridge {
  init {
    System.loadLibrary("pulse_app_lib")
  }

  @JvmStatic external fun importHealth(dir: String, payload: String, token: String): Boolean
  @JvmStatic external fun paired(dir: String): Boolean
  /** Home screen widgets: the data they draw, one tap, its sync, and what is placed. */
  @JvmStatic external fun widgets(dir: String, today: String, tz: String, now: String, days: Int): String
  @JvmStatic external fun widgetAction(dir: String, action: String, today: String): String
  @JvmStatic external fun widgetSync(dir: String, token: String): Boolean
  @JvmStatic external fun widgetsPlaced(dir: String, summary: String)
  @JvmStatic external fun widgetHeat(dir: String, today: String, spec: String): String
  /** Blocks until the next message (the stream stays open between calls). */
  @JvmStatic external fun listen(dir: String, token: String, after: Long): String
  /** Ends a blocked [listen]. */
  @JvmStatic external fun stop()
  @JvmStatic external fun fetch(dir: String, token: String, after: Long): String
  /** Approve/Deny/Reply on a card: `choice` approve|deny|detail. One attempt; nothing is queued. */
  @JvmStatic external fun answerCard(dir: String, token: String, card: String, choice: String, text: String?, digest: String): String
  /** {"ok":true,"state":...} for a card (`gone` if the hub no longer has it). */
  @JvmStatic external fun cardState(dir: String, token: String, card: String): String
  @JvmStatic external fun answer(dir: String, token: String, id: Long, action: String, text: String?): String
}

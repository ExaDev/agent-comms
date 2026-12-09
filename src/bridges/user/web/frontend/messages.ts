/**
 * Message conversion — transforms wire-format events into display messages,
 * delegated to the Rust/Wasm core module (`generated/`).
 */

import {
  deliveryEventToMessage as wasmDeliveryEventToMessage,
  formatTime as wasmFormatTime,
  roomMessageToDisplay as wasmRoomMessageToDisplay,
} from "../../../../../generated/core.js";
import type { DeliveryEvent, DisplayMessage, RoomMessage } from "./types.js";

/** Extracts `HH:MM:SS` from an ISO 8601 timestamp string. */
export function formatTime(timestamp: string): string {
  return wasmFormatTime(timestamp);
}

/**
 * Convert a delivery event to a display message for the UI.
 * Returns undefined if the event should not be displayed.
 */
export function deliveryEventToMessage(
  event: DeliveryEvent,
  currentRoom: string | undefined,
): DisplayMessage | undefined {
  return wasmDeliveryEventToMessage(event, currentRoom);
}

/** Convert a room message (from REST API history) to a display message. */
export function roomMessageToDisplay(m: RoomMessage): DisplayMessage {
  return wasmRoomMessageToDisplay(m);
}

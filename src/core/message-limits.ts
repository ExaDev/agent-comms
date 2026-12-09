/**
 * The size limit shared by every path that takes message text from outside this process: the web bridge's HTTP bodies and WebSocket messages, and the `content` of a message sent through the tool.
 */

import * as generatedCore from "../../generated/core.js";

export const MAX_MESSAGE_BYTES = generatedCore.MAX_MESSAGE_BYTES;

/** The `code` of the error raised for message content over MAX_MESSAGE_BYTES. */
export const MESSAGE_TOO_LARGE = generatedCore.MESSAGE_TOO_LARGE;

/** Throws a CommsError, before anything is sent, when `content` is longer than MAX_MESSAGE_BYTES in UTF-8. The text of the error states the limit and the size, never the content. */
export function requireMessageWithinLimit(content: string): void {
  generatedCore.requireMessageWithinLimit(content);
}

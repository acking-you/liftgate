import type { ChatImage } from "@/types/chat";

/** Images one message may carry. */
export const MAX_CHAT_IMAGES = 8;
/** Longest edge an attached image keeps; larger ones are scaled down before sending. */
const MAX_EDGE = 2048;
/** Images at most this large (and within the edge) are sent as they are. */
const KEEP_BYTES = 1_500_000;
/** Animated GIFs up to this size keep their frames; larger ones are sent as a still. */
const KEEP_GIF_BYTES = 4_000_000;
const ACCEPTED = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

export const CHAT_IMAGE_ACCEPT = [...ACCEPTED].join(",");

export function isChatImage(file: File): boolean {
  return ACCEPTED.has(file.type);
}

// Clipboard adapters sometimes label re-encoded JPEG bytes as PNG. Use the
// binary header for both preview and wire data without reading the file twice.
async function imageType(file: File): Promise<string> {
  const header = new Uint8Array(await file.slice(0, 12).arrayBuffer());
  const prefix = String.fromCharCode(...header);
  if (prefix.startsWith("\xff\xd8\xff")) return "image/jpeg";
  if (prefix.startsWith("\x89PNG\r\n\x1a\n")) return "image/png";
  if (prefix.startsWith("GIF87a") || prefix.startsWith("GIF89a")) return "image/gif";
  if (prefix.startsWith("RIFF") && prefix.slice(8) === "WEBP") return "image/webp";
  return file.type;
}

function readDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error ?? new Error("read failed"));
    reader.readAsDataURL(blob);
  });
}

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("decode failed"));
    image.src = url;
  });
}

/** Bytes a data URL decodes to. */
export function dataUrlBytes(dataUrl: string): number {
  const comma = dataUrl.indexOf(",");
  const payload = comma < 0 ? dataUrl : dataUrl.slice(comma + 1);
  const padding = payload.endsWith("==") ? 2 : payload.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((payload.length * 3) / 4) - padding);
}

/**
 * Reads an attached file as a chat image: small images go as they are, large ones are scaled
 * to a 2048px edge (and re-encoded as JPEG unless they are PNGs that stay small).
 */
export async function readChatImage(file: File): Promise<ChatImage> {
  const type = await imageType(file);
  const original = await readDataUrl(type === file.type ? file : file.slice(0, file.size, type));
  const image = await loadImage(original);
  const width = image.naturalWidth;
  const height = image.naturalHeight;
  const id = `img_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
  const name = file.name || "image";
  const fits = Math.max(width, height) <= MAX_EDGE;
  // GIFs within the edge keep their frames up to a size; past it they go as a still.
  const keep = type === "image/gif" ? KEEP_GIF_BYTES : KEEP_BYTES;
  if (fits && file.size <= keep) {
    return { id, mediaType: type, dataUrl: original, name, bytes: file.size, width, height };
  }
  const scale = Math.min(1, MAX_EDGE / Math.max(width, height));
  const w = Math.max(1, Math.round(width * scale));
  const h = Math.max(1, Math.round(height * scale));
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const context = canvas.getContext("2d");
  if (!context) {
    return { id, mediaType: type, dataUrl: original, name, bytes: file.size, width, height };
  }
  context.drawImage(image, 0, 0, w, h);
  let mediaType = "image/png";
  let dataUrl = canvas.toDataURL(mediaType);
  if (type !== "image/png" || dataUrlBytes(dataUrl) > KEEP_BYTES) {
    mediaType = "image/jpeg";
    // JPEG has no alpha: paint transparent areas white rather than black.
    context.globalCompositeOperation = "destination-over";
    context.fillStyle = "#ffffff";
    context.fillRect(0, 0, w, h);
    dataUrl = canvas.toDataURL(mediaType, 0.86);
  }
  return { id, mediaType, dataUrl, name, bytes: dataUrlBytes(dataUrl), width: w, height: h };
}

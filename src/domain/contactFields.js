import { modeIsCw, modeIsDigital, signalReportLength } from './modes.js';

export function parseFieldInput(input = {}, radioMode = 'CW') {
  const kind = String(input?.kind ?? 'string').toUpperCase();
  const maxLength =
    kind === 'RST'
      ? signalReportLength(radioMode)
      : Number.parseInt(input?.max_length, 10) || 8;
  return { kind, maxLength };
}

export function sanitizeRST(value, radioMode = 'CW') {
  const maxLength = signalReportLength(radioMode);
  let nextValue = value.replace(/[^1-9]/g, '').slice(0, maxLength);

  while (nextValue.length > 0 && !/^[1-5]$/.test(nextValue[0])) {
    nextValue = nextValue.slice(1);
  }

  return nextValue;
}

export function sanitizeCallsign(value) {
  return String(value ?? '')
    .toUpperCase()
    .replace(/[^A-Z0-9/?]/g, '')
    .slice(0, 12);
}

function sanitizeSingleLine(
  value,
  { kind, maxLength, preserveCase },
  radioMode,
) {
  let nextValue = String(value).slice(0, maxLength);

  if (kind === 'RST') {
    nextValue = sanitizeRST(nextValue, radioMode);
  } else if (kind === 'NUMERIC' || kind === 'SERIAL') {
    nextValue = nextValue.replace(/\D/g, '');
  } else if (!preserveCase) {
    nextValue = nextValue.toUpperCase();
  }

  return nextValue;
}

export function sanitizeConfiguredValue(field, value, radioMode = 'CW') {
  const { kind, maxLength } = parseFieldInput(field?.input, radioMode);
  const preserveCase = field?.preserve_case === true;
  const widget = String(field?.widget ?? '').toLowerCase();
  const maxLines =
    Number.isInteger(field?.max_lines) && field.max_lines > 0
      ? field.max_lines
      : null;

  if (widget === 'textarea' || maxLines !== null) {
    return String(value)
      .replace(/\r\n/g, '\n')
      .split('\n')
      .slice(0, maxLines ?? undefined)
      .map((line) =>
        sanitizeSingleLine(line, { kind, maxLength, preserveCase }, radioMode),
      )
      .join('\n');
  }

  return sanitizeSingleLine(
    value,
    { kind, maxLength, preserveCase },
    radioMode,
  );
}

export function sanitizeExchangeValue(field, value, radioMode = 'CW') {
  return sanitizeConfiguredValue(field, value, radioMode);
}

export function fieldDefault(field, radioMode, contestParams = {}) {
  const sourceParam = field?.source;
  const rawValue = sourceParam ? contestParams?.[sourceParam] : field?.default;

  if (rawValue === undefined || rawValue === null) {
    return '';
  }

  const value = String(rawValue);
  return sanitizeConfiguredValue(field, value, radioMode);
}

export function cutNumberString(value) {
  return String(value ?? '')
    .trim()
    .toUpperCase()
    .replaceAll('9', 'N');
}

export function messageExchangeFieldValue(field, value, radioMode) {
  const normalized = String(value ?? '')
    .trim()
    .toUpperCase();

  if (field?.adif === 'RST_SENT' && modeIsCw(radioMode)) {
    return cutNumberString(normalized);
  }

  const isSentSerial =
    field?.direction === 'sent' &&
    parseFieldInput(field?.input, radioMode).kind === 'SERIAL';
  if (!normalized || !isSentSerial) return normalized;

  if (modeIsCw(radioMode)) return normalized.padStart(2, '0');
  if (modeIsDigital(radioMode)) return normalized.padStart(3, '0');
  return normalized;
}

export function sentExchangeToken(
  field,
  exchangeValues = {},
  radioMode,
  contestParams = {},
) {
  const value =
    exchangeValues?.[field?.id] ??
    fieldDefault(field, radioMode, contestParams);
  return messageExchangeFieldValue(field, value, radioMode);
}

export function buildSentExchange(
  settings,
  exchangeValues = {},
  radioMode,
  contestParams = {},
) {
  return (settings?.exchange ?? [])
    .filter((field) => field.direction === 'sent')
    .map((field) =>
      sentExchangeToken(field, exchangeValues, radioMode, contestParams),
    )
    .filter((value) => value !== '')
    .join(' ');
}

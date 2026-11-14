export const LOGGER_MODE_OPTIONS = [
  'CW',
  'CW-R',
  'SSB',
  'FM',
  'AM',
  'DATA',
  'RTTY',
];

const SELECTABLE_MODES = new Set(LOGGER_MODE_OPTIONS);
const CW_MODES = new Set(['CW', 'CW-R']);
const PHONE_MODES = new Set(['SSB', 'FM', 'AM']);
const DIGITAL_MODES = new Set(['DATA', 'RTTY']);

export function normalizeLoggerMode(mode) {
  return String(mode ?? '')
    .trim()
    .toUpperCase();
}

export function isSelectableMode(mode) {
  return SELECTABLE_MODES.has(normalizeLoggerMode(mode));
}

export function modeIsCw(mode) {
  return CW_MODES.has(normalizeLoggerMode(mode));
}

export function modeIsPhone(mode) {
  return PHONE_MODES.has(normalizeLoggerMode(mode));
}

export function modeIsDigital(mode) {
  return DIGITAL_MODES.has(normalizeLoggerMode(mode));
}

export function signalReportLength(mode) {
  return modeIsCw(mode) || modeIsDigital(mode) ? 3 : 2;
}

export function adifModeForLoggerMode(mode) {
  const normalizedMode = normalizeLoggerMode(mode);
  if (modeIsCw(normalizedMode)) return 'CW';
  if (normalizedMode === 'DATA') return 'RTTY';
  return normalizedMode;
}

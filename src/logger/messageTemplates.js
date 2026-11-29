import {
  adifModeForLoggerMode,
  modeIsDigital,
  modeIsPhone,
} from '../domain/modes.js';
import {
  buildSentExchange,
  fieldDefault,
  messageExchangeFieldValue,
} from '../domain/contactFields.js';
import { DEFAULT_MESSAGE_LABELS } from './mainWindowHelpers.js';

export function messageModeKeyForOperatingMode(operatingMode) {
  return operatingMode === 'Run' ? 'run' : 's&p';
}

export function selectMessageModeLabels({ radioMode, messageLabels }) {
  return modeIsPhone(radioMode)
    ? (messageLabels?.voice ?? null)
    : modeIsDigital(radioMode)
      ? (messageLabels?.digital ?? messageLabels?.cw ?? messageLabels)
      : (messageLabels?.cw ?? messageLabels);
}

export function resolveMessageLabels(modeMessageLabels, messageModeKey) {
  return modeMessageLabels?.[messageModeKey] ?? DEFAULT_MESSAGE_LABELS[messageModeKey];
}

export function buildMessageFields({
  stationCallsign,
  operatorCallsign,
  callSign,
  settings,
  values,
  radioMode,
  contestParams = {},
}) {
  const fields = {
    STATION_CALLSIGN: stationCallsign,
    OPERATOR: operatorCallsign,
    CALL: String(callSign ?? '').trim().toUpperCase(),
  };

  for (const field of settings?.exchange ?? []) {
    fields[field.adif] = messageExchangeFieldValue(
      field,
      values?.[field.id] ?? fieldDefault(field, radioMode, contestParams),
      radioMode,
    );
  }

  fields.EXCH = buildSentExchange(settings, values, radioMode, contestParams);

  return fields;
}

export function buildContactFields({
  callSign,
  currentBandName = '',
  radioFrequencyHz,
  radioMode,
  settings,
  values,
  resolveExchangeValue,
}) {
  const contact = {
    CALL: String(callSign ?? '').trim().toUpperCase(),
    BAND: currentBandName ?? '',
    FREQ: radioFrequencyHz,
    MODE: adifModeForLoggerMode(radioMode),
  };

  for (const field of settings?.exchange ?? []) {
    contact[field.adif] = String(resolveExchangeValue(field, values))
      .trim()
      .toUpperCase();
  }

  return contact;
}

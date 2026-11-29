import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildContactFields,
  buildMessageFields,
  messageModeKeyForOperatingMode,
  resolveMessageLabels,
  selectMessageModeLabels,
} from './messageTemplates.js';
import { DEFAULT_MESSAGE_LABELS } from './mainWindowHelpers.js';

test('message mode key follows the operating mode', () => {
  assert.equal(messageModeKeyForOperatingMode('Run'), 'run');
  assert.equal(messageModeKeyForOperatingMode('S&P'), 's&p');
  assert.equal(messageModeKeyForOperatingMode('anything else'), 's&p');
});

test('message mode labels follow the radio mode with digital fallback', () => {
  const messageLabels = {
    cw: { run: ['cw-run'], 's&p': ['cw-sp'] },
    digital: { run: ['digi-run'], 's&p': ['digi-sp'] },
    voice: { run: ['voice-run'], 's&p': ['voice-sp'] },
  };

  assert.deepEqual(
    selectMessageModeLabels({ radioMode: 'SSB', messageLabels }),
    messageLabels.voice,
  );
  assert.deepEqual(
    selectMessageModeLabels({ radioMode: 'DATA', messageLabels }),
    messageLabels.digital,
  );
  assert.deepEqual(
    selectMessageModeLabels({ radioMode: 'CW', messageLabels }),
    messageLabels.cw,
  );
  assert.deepEqual(
    selectMessageModeLabels({
      radioMode: 'RTTY',
      messageLabels: { cw: messageLabels.cw },
    }),
    messageLabels.cw,
  );
  assert.equal(selectMessageModeLabels({ radioMode: 'SSB' }), null);
  assert.equal(selectMessageModeLabels({ radioMode: 'CW' }), undefined);
});

test('active labels resolve the mode key with default fallback', () => {
  const grouped = { run: ['a'], 's&p': ['b'] };
  assert.deepEqual(resolveMessageLabels(grouped, 'run'), ['a']);
  assert.deepEqual(resolveMessageLabels(grouped, 's&p'), ['b']);
  assert.deepEqual(resolveMessageLabels(null, 'run'), DEFAULT_MESSAGE_LABELS.run);
  assert.deepEqual(
    resolveMessageLabels({}, 's&p'),
    DEFAULT_MESSAGE_LABELS['s&p'],
  );
});

const exchangeSettings = {
  exchange: [
    {
      id: 'rst-sent',
      adif: 'RST_SENT',
      direction: 'sent',
      input: { kind: 'rst' },
      default: 599,
    },
    {
      id: 'name',
      adif: 'NAME',
      direction: 'received',
      input: { kind: 'text' },
      default: 'Greg',
    },
  ],
};

test('message fields prefer live values over defaults and normalize callsigns', () => {
  const fields = buildMessageFields({
    stationCallsign: 'N0CALL',
    operatorCallsign: 'OP',
    callSign: ' k1abc ',
    settings: exchangeSettings,
    values: { 'rst-sent': '579', name: ' bob ' },
    radioMode: 'SSB',
    contestParams: {},
  });

  assert.equal(fields.STATION_CALLSIGN, 'N0CALL');
  assert.equal(fields.OPERATOR, 'OP');
  assert.equal(fields.CALL, 'K1ABC');
  assert.equal(fields.RST_SENT, '579');
  assert.equal(fields.NAME, 'BOB');
  assert.equal(fields.EXCH, '579');
});

test('message fields fall back to settings defaults and cut CW reports', () => {
  const fields = buildMessageFields({
    stationCallsign: 'N0CALL',
    operatorCallsign: '',
    callSign: 'W1AW',
    settings: exchangeSettings,
    values: {},
    radioMode: 'CW',
    contestParams: {},
  });

  assert.equal(fields.RST_SENT, '5NN');
  assert.equal(fields.NAME, 'GREG');
  assert.equal(fields.EXCH, '5NN');
});

test('contact fields carry band, frequency, ADIF mode, and resolved exchange values', () => {
  const contact = buildContactFields({
    callSign: ' ve3abc ',
    currentBandName: '20M',
    radioFrequencyHz: 14074000,
    radioMode: 'CW-R',
    settings: exchangeSettings,
    values: { name: 'Ann' },
    resolveExchangeValue: (field, values) => values?.[field.id] ?? field.default,
  });

  assert.equal(contact.CALL, 'VE3ABC');
  assert.equal(contact.BAND, '20M');
  assert.equal(contact.FREQ, 14074000);
  assert.equal(contact.MODE, 'CW');
  assert.equal(contact.NAME, 'ANN');
  assert.equal(contact.RST_SENT, '599');
});

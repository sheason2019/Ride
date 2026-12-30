import type { TFunction } from 'i18next';
import type { HostFailure } from './hostTypes';

export function formatFailureSummary(
  t: TFunction,
  failure: HostFailure,
): string {
  switch (failure.code) {
    case 'central_running':
      return t('failureCentralRunning');
    case 'config_parse':
      return t('failureConfigParse');
    case 'central_io':
    case 'pref_io':
      return t('failureConfigIo');
    case 'central_bind':
      return t('failureBind');
    case 'transport':
      return t('failureTransport');
    case 'stream':
      return t('failureStream');
    case 'unauthorized':
    case 'credential':
      return t('failureCredential');
    case 'invalid_request':
    case 'url':
      return failure.message || t('failureInvalid');
    default:
      return failure.message || t('failureOther');
  }
}

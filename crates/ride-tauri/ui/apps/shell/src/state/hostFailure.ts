import type { HostFailure } from './hostTypes';

export function formatFailureSummary(
  t: (k: string, o?: Record<string, unknown>) => string,
  failure: HostFailure,
): string {
  switch (failure.code) {
    case 'daemon_running':
      return t('failureDaemonRunning');
    case 'config_parse':
      return t('failureConfigParse');
    case 'daemon_io':
    case 'pref_io':
      return t('failureConfigIo');
    case 'daemon_bind':
      return t('failureBind');
    case 'transport':
      return t('failureTransport');
    case 'api':
      return t('failureApi', { status: failure.status ?? 0 });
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

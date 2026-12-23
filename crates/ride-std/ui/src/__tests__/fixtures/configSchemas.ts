import type { IntegrationEntry, ModuleConfigEntry } from '../../config/schemaTypes';

export const SAMPLE_INTEGRATIONS: IntegrationEntry[] = [
  {
    id: 'zhipu',
    name: 'Zhipu (GLM Coding Plan)',
    configured: true,
    key_hint: 'sk-...9988',
    models: [
      {
        name: 'zhipu/glm-5.4',
        id: 'glm-5.4',
        context_length: 1048576,
        max_output_tokens: 131072,
        efforts: [],
        vision: true,
      },
    ],
  },
  {
    id: 'kimi',
    name: 'Kimi (Kimi Code)',
    configured: false,
    key_hint: null,
    models: [
      {
        name: 'kimi/k3.2-flash',
        id: 'k3.2-flash',
        context_length: 1048576,
        max_output_tokens: 65536,
        efforts: ['low', 'high', 'max'],
        vision: true,
      },
    ],
  },
  {
    id: 'minimax',
    name: 'MiniMax (M Plan)',
    configured: false,
    key_hint: null,
    models: [
      {
        name: 'minimax/MiniMax-M4',
        id: 'MiniMax-M4',
        context_length: 1000000,
        max_output_tokens: 131072,
        efforts: ['low', 'medium', 'high', 'xhigh', 'max'],
        vision: true,
      },
    ],
  },
];

export const SAMPLE_PROVIDERS_ENTRY: ModuleConfigEntry = {
  module_id: 'ghcr.io/sheason2019/ride-std-provider',
  section: 'providers',
  title: 'Custom Providers',
  title_i18n: { zh: '自定义供应商' },
  description: 'Configure custom LLM endpoints and models.',
  order: 10,
  root: {
    kind: 'named_map',
    item_label: 'Provider',
    key_label: 'Provider name',
    key_placeholder: 'e.g. openai, anthropic',
    summary_fields: ['apiType', 'base_url'],
    fields: [
      {
        key: 'apiType',
        label: 'Protocol',
        required: true,
        schema: {
          kind: 'select',
          default: 'openai_responses',
          options: [
            { value: 'openai_chat_complete', label: 'OpenAI Chat Completions' },
            { value: 'openai_responses', label: 'OpenAI Responses' },
            { value: 'anthropic_messages', label: 'Anthropic Messages' },
          ],
        },
      },
      {
        key: 'base_url',
        label: 'Base URL',
        required: true,
        schema: { kind: 'string', placeholder: 'https://api.openai.com/v1' },
      },
      {
        key: 'api_key',
        label: 'API key',
        schema: { kind: 'secret', placeholder: 'sk-...' },
      },
      {
        key: 'models',
        label: 'Models',
        schema: {
          kind: 'named_map',
          item_label: 'Model',
          key_label: 'Model name',
          key_placeholder: 'e.g. gpt-5.4, claude-sonnet-4-5',
          summary_fields: ['id'],
          fields: [
            {
              key: 'id',
              label: 'Upstream model ID',
              schema: {
                kind: 'string',
                placeholder: 'Defaults to model name',
                empty_as_null: true,
              },
            },
            {
              key: 'effort',
              label: 'Reasoning efforts',
              schema: {
                kind: 'multi_select',
                options: [
                  { value: 'low', label: 'Low' },
                  { value: 'high', label: 'High' },
                ],
              },
            },
          ],
        },
      },
    ],
  },
  value: {
    openai: {
      apiType: 'openai_responses',
      base_url: 'https://api.openai.com/v1',
      api_key_configured: true,
      api_key_hint: 'sk-...test',
      models: {
        'gpt-5': { id: 'gpt-5-upstream', effort: ['high'] },
      },
    },
  },
};

export const SAMPLE_MCP_ENTRY: ModuleConfigEntry = {
  module_id: 'ghcr.io/sheason2019/ride-std-ext-mcp',
  section: 'mcp',
  title: 'MCP Servers',
  title_i18n: { zh: 'MCP 服务' },
  description: 'Configure stdio and HTTP MCP servers.',
  order: 20,
  root: {
    kind: 'named_map',
    item_label: 'MCP server',
    key_label: 'Server name',
    summary_fields: ['type', 'command', 'url'],
    fields: [
      { key: 'enabled', label: 'Enabled', schema: { kind: 'boolean', default: true } },
      {
        key: 'type',
        label: 'Transport',
        required: true,
        schema: {
          kind: 'select',
          default: 'stdio',
          options: [
            { value: 'stdio', label: 'Stdio' },
            { value: 'http', label: 'Streamable HTTP' },
          ],
        },
      },
      {
        key: 'command',
        label: 'Command',
        required: true,
        visible_when: { field: 'type', equals: 'stdio' },
        schema: { kind: 'string', placeholder: 'npx' },
      },
      {
        key: 'url',
        label: 'Endpoint URL',
        required: true,
        visible_when: { field: 'type', equals: 'http' },
        schema: { kind: 'string', placeholder: 'https://example.com/mcp' },
      },
    ],
  },
  value: {
    fs: {
      enabled: true,
      type: 'stdio',
      command: 'npx',
    },
  },
};

export const SAMPLE_AGENT_PROFILE_ENTRY: ModuleConfigEntry = {
  module_id: 'ghcr.io/sheason2019/ride-std-agent',
  section: 'agent',
  title: 'Agent Profile',
  title_i18n: { zh: 'Agent 基础配置' },
  description: "Customize this agent's name, summary, and additional system prompt.",
  order: 0,
  root: {
    kind: 'object',
    fields: [
      {
        key: 'name',
        label: 'Name',
        required: true,
        schema: { kind: 'string', placeholder: 'Agent name' },
      },
      {
        key: 'description',
        label: 'Description',
        schema: { kind: 'string', empty_as_null: true, placeholder: 'Optional short description' },
      },
      {
        key: 'system_prompt',
        label: 'Custom system prompt',
        schema: {
          kind: 'string',
          multiline: true,
          empty_as_null: true,
          placeholder: 'Role, constraints, or tone for this agent…',
        },
      },
    ],
  },
  value: {
    name: 'alpha',
    description: 'Primary assistant',
    system_prompt: 'Be concise.',
  },
};

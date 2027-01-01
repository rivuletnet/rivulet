import js from '@eslint/js';
import svelte from 'eslint-plugin-svelte';
import globals from 'globals';
import ts from 'typescript-eslint';
import svelteConfig from './svelte.config.js';

// Check literal templates in both TypeScript and Svelte markup, before interpolation.
// The Chinese argument can also be a shared term from the generated tables.
const translations = {
  meta: { schema: [] },
  create(context) {
    return {
      'CallExpression[callee.name="tr"]'(node) {
        const args = node.arguments;
        const expected = new Set(args.slice(3).map((_, index) => '$' + (index + 1)));
        for (const [index, arg] of args.slice(0, 3).entries()) {
          if (arg.type !== 'Literal' || typeof arg.value !== 'string') continue;
          const labels = new Set(arg.value.match(/\$\d+/g));
          if (labels.size !== expected.size || [...expected].some((value) => !labels.has(value))) {
            context.report({
              node: arg,
              message: 'Translation placeholders must match the supplied values.',
            });
          }
          if (!arg.value.trim() || (index > 0 && /\p{Script=Han}/u.test(arg.value))) {
            context.report({ node: arg, message: 'Empty or untranslated label.' });
          }
        }
      },
    };
  },
};

export default ts.config(
  { ignores: ['dist/', 'node_modules/', 'src/lib/api/schema.gen.ts', 'src/lib/text.gen.ts'] },
  js.configs.recommended,
  {
    files: ['src/**/*.ts', 'src/**/*.svelte'],
    ignores: ['**/*.test.ts'],
    plugins: { panel: { rules: { translations } } },
    rules: { 'panel/translations': 'error' },
  },
  ...ts.configs.strict,
  ...svelte.configs.recommended,
  {
    languageOptions: { globals: { ...globals.browser, ...globals.node } },
  },
  {
    files: ['**/*.svelte', '**/*.svelte.ts'],
    languageOptions: {
      parserOptions: {
        projectService: true,
        extraFileExtensions: ['.svelte'],
        parser: ts.parser,
        svelteConfig,
      },
    },
  },
  {
    rules: {
      '@typescript-eslint/no-unused-vars': ['error', { argsIgnorePattern: '^_', varsIgnorePattern: '^_' }],
      'svelte/no-at-html-tags': 'error',
    },
  },
);

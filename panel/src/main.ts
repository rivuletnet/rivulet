import { mount } from 'svelte';
import './colors.gen.css';
import './app.css';
import { locale } from './lib/locale';
import App from './App.svelte';

document.documentElement.lang = locale;
mount(App, { target: document.getElementById('app') as HTMLElement });

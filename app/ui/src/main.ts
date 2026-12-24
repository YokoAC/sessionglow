import { mount } from 'svelte'
import '@fontsource-variable/inter'
import './app.css'
import App from './App.svelte'
import Glow from './lib/Glow.svelte'

// The screen signal is a second window of the same page (app/src-tauri/src/screen.rs).
const glow = location.hash === '#glow'
document.documentElement.classList.toggle('see-through', glow)
mount(glow ? Glow : App, { target: document.getElementById('app')! })

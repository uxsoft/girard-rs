const $=s=>document.querySelector(s);
const root=document.documentElement,body=document.body;
root.dataset.theme=new URLSearchParams(location.search).get('theme')||'dark';
function sync(){ $('[data-action=theme]').textContent=root.dataset.theme==='dark'?'Light mode':'Dark mode' }
sync();
$('[data-action=theme]').onclick=()=>{root.dataset.theme=root.dataset.theme==='dark'?'light':'dark';sync()};
let timer;
function toast(message){$('.toast').textContent=message;$('.toast').hidden=false;clearTimeout(timer);timer=setTimeout(()=>$('.toast').hidden=true,2600)}
function panel(open){$('.design-panel').hidden=!open;document.querySelectorAll('[data-action=language]').forEach(b=>b.setAttribute('aria-expanded',String(open)));if(open)$('[data-action=close]').focus()}
document.querySelectorAll('[data-action=language]').forEach(b=>b.onclick=()=>panel($('.design-panel').hidden));
$('[data-action=close]').onclick=()=>panel(false);
document.querySelectorAll('[data-action=sessions]').forEach(b=>b.onclick=()=>body.classList.toggle('show-sessions'));
const initial=$('.thread').innerHTML;
function newChat(){ $('.thread').hidden=true;$('.empty').hidden=false;$('.topbar .heading').textContent='New conversation';$('.composer textarea').value='';$('.composer textarea').focus();body.classList.remove('show-sessions');document.querySelectorAll('.session').forEach(b=>b.classList.remove('selected')) }
document.querySelectorAll('[data-action=new]').forEach(b=>b.onclick=newChat);
document.querySelectorAll('.session').forEach(b=>b.onclick=()=>{document.querySelectorAll('.session').forEach(x=>x.classList.remove('selected'));b.classList.add('selected');$('.thread').innerHTML=initial;$('.thread').hidden=false;$('.empty').hidden=true;$('.topbar .heading').textContent=b.querySelector('.name').textContent;body.classList.remove('show-sessions');bindThread()});
document.querySelectorAll('.suggestions button').forEach(b=>b.onclick=()=>{$('.composer textarea').value=b.textContent;$('.composer textarea').focus()});
function bindThread(){document.querySelectorAll('[data-action=allow],[data-action=deny]').forEach(b=>b.onclick=()=>{const card=b.closest('.permission');card.innerHTML='<div class="permission-title">'+(b.dataset.action==='allow'?'✓ Allowed for this conversation':'Request declined')+'</div><span class="muted">Design preview only. No command was run.</span>'});document.querySelectorAll('[data-action=copy]').forEach(b=>b.onclick=async()=>{try{await navigator.clipboard.writeText('Keep the agent process alive for the lifetime of the session.');toast('Response copied')}catch{toast('Clipboard unavailable in this preview')}});document.querySelectorAll('[data-action=good]').forEach(b=>b.onclick=()=>{b.setAttribute('aria-pressed','true');toast('Feedback selected in this preview')})}
bindThread();
$('.composer').onsubmit=e=>{e.preventDefault();const input=$('.composer textarea'),value=input.value.trim();if(!value)return;$('.empty').hidden=true;$('.thread').hidden=false;const message=document.createElement('div');message.className='user-message';message.textContent=value;$('.thread').append(message);const reply=document.createElement('p');reply.className='muted';reply.textContent='This is an interactive design study. Your message stays in this page; no agent is connected.';$('.thread').append(reply);input.value='';$('.scroll').scrollTop=$('.scroll').scrollHeight};
$('.composer textarea').onkeydown=e=>{if(e.key==='Enter'&&!e.shiftKey){e.preventDefault();$('.composer').requestSubmit()}};
document.querySelectorAll('[data-action=attach]').forEach(b=>b.onclick=()=>$('#attachment').click());
$('#attachment').onchange=e=>{if(e.target.files[0])toast('Attachment selected: '+e.target.files[0].name+' (preview only)')};
document.querySelectorAll('[data-action=review]').forEach(b=>b.onclick=()=>{const diff=$('.diff');if(diff){diff.scrollIntoView({behavior:'smooth',block:'center'});toast('Showing the example change')}});
document.addEventListener('keydown',e=>{if(e.key==='Escape'){panel(false);body.classList.remove('show-sessions')}if((e.metaKey||e.ctrlKey)&&e.key==='n'){e.preventDefault();newChat()}});

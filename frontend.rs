//! Built-in zero-asset web frontend (dark, responsive, /pgapi compatible).

use crate::api::AppState;
use crate::json::{self, Value};

pub const APP_CSS: &str = r##"
:root{--bg:#0e1117;--bg2:#161b22;--bg3:#1c2330;--line:#2b3444;--fg:#e6edf3;--muted:#8b98a9;--accent:#4f9cf9;--accent2:#6c5ce7;--danger:#f85149;--ok:#3fb950;--radius:10px}
*{box-sizing:border-box}
html,body{margin:0;padding:0;background:var(--bg);color:var(--fg);font:14px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,"Helvetica Neue",Arial,"PingFang SC","Microsoft YaHei",sans-serif}
a{color:var(--accent);text-decoration:none}
button,input,select,textarea{font:inherit;color:inherit}
button{cursor:pointer}
header{position:sticky;top:0;z-index:30;display:flex;align-items:center;gap:12px;padding:10px 18px;background:rgba(14,17,23,.92);backdrop-filter:blur(12px);border-bottom:1px solid var(--line);flex-wrap:wrap}
.brand{display:flex;align-items:center;gap:9px;font-size:17px;font-weight:700;letter-spacing:.2px;white-space:nowrap}
.brand svg{width:26px;height:26px;fill:var(--accent)}
.search{flex:1;min-width:220px;position:relative}
.search input{width:100%;padding:9px 14px 9px 36px;background:var(--bg2);border:1px solid var(--line);border-radius:999px;outline:none}
.search input:focus{border-color:var(--accent);box-shadow:0 0 0 3px rgba(79,156,249,.15)}
.search .ico{position:absolute;left:12px;top:50%;transform:translateY(-50%);color:var(--muted);width:16px;height:16px;fill:currentColor}
nav{display:flex;gap:4px;align-items:center}
.nav-btn{padding:7px 12px;background:transparent;border:1px solid transparent;border-radius:8px;color:var(--muted);white-space:nowrap}
.nav-btn:hover{color:var(--fg);background:var(--bg2)}
.nav-btn.active{color:var(--fg);background:var(--bg3);border-color:var(--line)}
.icon-btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;padding:7px 11px;background:var(--bg2);border:1px solid var(--line);border-radius:8px;color:var(--fg)}
.icon-btn:hover{background:var(--bg3);border-color:var(--accent)}
.icon-btn svg{width:16px;height:16px;fill:currentColor}
main{max-width:1600px;margin:0 auto;padding:18px}
.breadcrumb{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin:0 0 16px;color:var(--muted)}
.breadcrumb button{background:none;border:0;color:var(--accent);padding:2px 4px}
.breadcrumb .sep{opacity:.5}
.toolbar{display:flex;align-items:center;gap:10px;margin-bottom:16px;flex-wrap:wrap}
.toolbar h2{margin:0;font-size:18px;font-weight:600}
.spacer{flex:1}
.badge{display:inline-block;padding:2px 8px;border-radius:999px;background:var(--bg3);border:1px solid var(--line);color:var(--muted);font-size:12px}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(170px,1fr));gap:12px}
.card{background:var(--bg2);border:1px solid var(--line);border-radius:var(--radius);overflow:hidden;transition:transform .15s,border-color .15s;cursor:pointer}
.card:hover{transform:translateY(-2px);border-color:var(--accent)}
.card .thumb{width:100%;aspect-ratio:4/3;object-fit:cover;display:block;background:var(--bg3)}
.card .dirthumb{width:100%;aspect-ratio:4/3;display:flex;align-items:center;justify-content:center;background:linear-gradient(135deg,var(--bg3),#263449)}
.card .dirthumb svg{width:48px;height:48px;fill:var(--accent);opacity:.85}
.card .meta{padding:8px 10px}
.card .name{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.card .sub{color:var(--muted);font-size:12px;display:flex;justify-content:space-between;gap:6px}
.card.video .play{position:absolute;top:8px;right:8px;background:rgba(0,0,0,.6);border-radius:50%;padding:5px}
.empty{padding:60px 20px;text-align:center;color:var(--muted)}
.empty svg{width:56px;height:56px;fill:var(--line);margin-bottom:12px}
.spinner{width:26px;height:26px;border:3px solid var(--line);border-top-color:var(--accent);border-radius:50%;animation:spin .8s linear infinite;margin:40px auto}
@keyframes spin{to{transform:rotate(360deg)}}
.modal{position:fixed;inset:0;z-index:60;background:rgba(0,0,0,.86);display:none;align-items:center;justify-content:center;padding:20px}
.modal.open{display:flex}
.lightbox{position:relative;display:flex;flex-direction:column;max-width:96vw;max-height:94vh;background:var(--bg2);border:1px solid var(--line);border-radius:var(--radius);overflow:hidden}
.lb-bar{display:flex;align-items:center;gap:10px;padding:8px 14px;border-bottom:1px solid var(--line);background:var(--bg2)}
.lb-bar .title{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.lb-body{display:flex;min-height:0;flex:1}
.lb-img-wrap{flex:1;display:flex;align-items:center;justify-content:center;background:#090b0f;min-width:0;min-height:50vh;position:relative}
.lb-img-wrap img,.lb-img-wrap video{max-width:100%;max-height:78vh;object-fit:contain}
.lb-info{width:290px;padding:14px;border-left:1px solid var(--line);overflow:auto;background:var(--bg2)}
.lb-info h4{margin:0 0 8px;font-size:14px;color:var(--muted);text-transform:uppercase;letter-spacing:.6px}
.kv{display:flex;justify-content:space-between;gap:8px;padding:4px 0;border-bottom:1px solid var(--line);font-size:13px}
.kv span:first-child{color:var(--muted)}
.kv span:last-child{text-align:right;word-break:break-all}
.tags{display:flex;flex-wrap:wrap;gap:5px;margin-top:6px}
.tag{padding:2px 8px;background:var(--bg3);border-radius:999px;font-size:12px;color:var(--accent);cursor:pointer}
.lb-nav{position:absolute;top:50%;transform:translateY(-50%);width:44px;height:44px;border-radius:50%;background:rgba(20,25,35,.8);border:1px solid var(--line);color:var(--fg);font-size:22px;display:flex;align-items:center;justify-content:center}
.lb-nav.prev{left:12px}.lb-nav.next{right:12px}.lb-nav:hover{background:var(--accent);color:#fff}
.dialog{background:var(--bg2);border:1px solid var(--line);border-radius:12px;padding:22px;width:min(420px,94vw);box-shadow:0 20px 60px rgba(0,0,0,.6)}
.dialog h3{margin:0 0 16px}
.field{margin-bottom:12px}
.field label{display:block;margin-bottom:5px;color:var(--muted);font-size:12px}
.field input,.field select,.field textarea{width:100%;padding:9px 11px;background:var(--bg);border:1px solid var(--line);border-radius:8px;outline:none}
.field input:focus,.field select:focus,.field textarea:focus{border-color:var(--accent)}
.row{display:flex;gap:8px;justify-content:flex-end;margin-top:16px}
.btn{padding:8px 16px;border-radius:8px;border:1px solid var(--line);background:var(--bg3);font-weight:600}
.btn.primary{background:var(--accent);border-color:var(--accent);color:#06101d}
.btn.danger{background:var(--danger);border-color:var(--danger);color:#fff}
.btn:hover{filter:brightness(1.12)}
.panel{background:var(--bg2);border:1px solid var(--line);border-radius:var(--radius);padding:16px;margin-bottom:14px}
.panel h3{margin:0 0 12px;font-size:15px}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:12px;margin-bottom:18px}
.stat{background:var(--bg2);border:1px solid var(--line);border-radius:var(--radius);padding:16px}
.stat .n{font-size:26px;font-weight:700;color:var(--accent)}
.stat .l{color:var(--muted);font-size:12px;margin-top:2px}
table{width:100%;border-collapse:collapse}
th,td{text-align:left;padding:9px 10px;border-bottom:1px solid var(--line)}
th{color:var(--muted);font-weight:600;font-size:12px;text-transform:uppercase}
.toast{position:fixed;bottom:20px;right:20px;z-index:100;padding:10px 16px;border-radius:8px;background:var(--bg3);border:1px solid var(--line);box-shadow:0 8px 30px rgba(0,0,0,.5);opacity:0;transform:translateY(10px);transition:.2s;pointer-events:none}
.toast.show{opacity:1;transform:translateY(0)}
.toast.err{border-color:var(--danger)}
.toast.ok{border-color:var(--ok)}
code{background:var(--bg3);padding:2px 5px;border-radius:4px;font-size:12px}
@media(max-width:800px){.lb-body{flex-direction:column}.lb-info{width:100%;border-left:0;border-top:1px solid var(--line);max-height:30vh}header{padding:8px 10px}main{padding:10px}.grid{grid-template-columns:repeat(auto-fill,minmax(130px,1fr))}}
"##;

pub const APP_JS: &str = r##"
(function(){
'use strict';
var cfg = window.PIGALLERY_CONFIG || {};
var base = (cfg.urlBase || '');
var api = base + (cfg.apiPath || '/pgapi');
var I18N = {
  en: {gallery:'Gallery',search:'Search',albums:'Albums',shares:'Shares',admin:'Admin',login:'Sign in',logout:'Sign out',users:'Users',settings:'Settings',reindex:'Re-index',folders:'Folders',items:'Items',photos:'Photos',videos:'Videos',size:'Size',camera:'Camera',date:'Date',keywords:'Keywords',download:'Download',slideshow:'Slideshow',create:'Create',cancel:'Cancel',save:'Save',password:'Password',username:'Username',noResults:'Nothing here yet'},
  'zh-CN': {gallery:'图库',search:'搜索',albums:'相册',shares:'分享',admin:'管理',login:'登录',logout:'退出',users:'用户',settings:'设置',reindex:'重建索引',folders:'文件夹',items:'项目',photos:'照片',videos:'视频',size:'大小',camera:'相机',date:'日期',keywords:'关键词',download:'下载',slideshow:'幻灯片',create:'创建',cancel:'取消',save:'保存',password:'密码',username:'用户名',noResults:'暂无内容'}
};
var lang = document.cookie.match(/(?:^|;\s*)pigallery2-lang=([^;]+)/);
lang = lang ? decodeURIComponent(lang[1]) : 'en';
if (!I18N[lang]) lang = 'en';
function t(k){return (I18N[lang]&&I18N[lang][k])||I18N.en[k]||k;}
var state = {me:null,view:'gallery',path:'',items:[],dirs:[],media:[],filter:'',lightboxIndex:-1,slideshow:null,albums:[],shares:[]};
var $ = function(s,r){return (r||document).querySelector(s);};
var el = function(tag,cls,txt){var e=document.createElement(tag);if(cls)e.className=cls;if(txt!==undefined)e.textContent=txt;return e;};
var esc = function(s){return String(s==null?'':s).replace(/[&<>"']/g,function(c){return {'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c];});};
function toast(msg,err){var x=$('#toast');x.textContent=msg;x.className='toast show '+(err?'err':'ok');clearTimeout(x._t);x._t=setTimeout(function(){x.className='toast';},3200);}
async function apiReq(path,opt){
  opt=opt||{};
  var headers=opt.headers||{};
  if(opt.json!==undefined){headers['Content-Type']='application/json';opt.body=JSON.stringify(opt.json);}
  opt.headers=headers;opt.credentials='same-origin';
  var r=await fetch(api+path,opt);
  var j;
  try{j=await r.json();}catch(e){throw new Error('HTTP '+r.status);}
  if(j.error) throw new Error(j.error.message||('Error '+j.error.code));
  return j.result;
}
function mediaPath(m){var d=m.directory||{};return [d.path,d.name,m.name].filter(Boolean).join('/');}
function mediaUrl(m,suffix){return api+'/gallery/content/'+mediaPath(m).split('/').map(encodeURIComponent).join('/')+(suffix?'/'+suffix:'');}
function dirUrl(d){return [d.path,d.name].filter(Boolean).join('/');}
function fmtDate(ms){if(!ms)return '';try{return new Date(ms).toLocaleString();}catch(e){return '';}}
function fmtSize(n){if(!n)return '';if(n<1024)return n+' B';if(n<1048576)return (n/1024).toFixed(1)+' KB';return (n/1048576).toFixed(1)+' MB';}

function renderNav(){
  $('nav').innerHTML='';
  [['gallery',t('gallery')],['albums',t('albums')],['shares',t('shares')],['admin',t('admin')]].forEach(function(x){
    if(x[0]==='admin'&&(!state.me||state.me.role<4))return;
    var b=el('button','nav-btn'+(state.view===x[0]?' active':''),x[1]);
    b.onclick=function(){state.view=x[0];if(x[0]==='gallery')state.path='';renderNav();load();};
    $('nav').appendChild(b);
  });
  var u=$('#userbox');u.innerHTML='';
  if(state.me&&state.me.id){
    u.appendChild(el('span','badge',state.me.name));
    var lo=el('button','icon-btn',t('logout'));lo.onclick=async function(){await apiReq('/user/logout',{method:'POST'});state.me=null;await whoami();renderNav();load();};u.appendChild(lo);
  } else {
    var li=el('button','icon-btn',t('login'));li.onclick=showLogin;u.appendChild(li);
  }
}
function showLogin(){
  var d=$('#loginDialog');d.innerHTML='';
  d.appendChild(el('h3','',t('login')));
  var f=el('form');
  ['username','password'].forEach(function(k){
    var w=el('div','field');w.appendChild(el('label','',t(k)));
    var i=el('input');i.type=k==='password'?'password':'text';i.required=true;i.name=k;w.appendChild(i);f.appendChild(w);
  });
  var row=el('div','row');
  var c=el('button','btn',t('cancel'));c.type='button';c.onclick=function(){d.parentNode.classList.remove('open');};
  var s=el('button','btn primary',t('login'));s.type='submit';row.appendChild(c);row.appendChild(s);f.appendChild(row);
  f.onsubmit=async function(e){e.preventDefault();try{
    state.me=await apiReq('/user/login',{method:'POST',json:{login:f.username.value,password:f.password.value}});
    d.parentNode.classList.remove('open');renderNav();load();toast('OK');
  }catch(err){toast(err.message,true);}};
  d.appendChild(f);$('#loginModal').classList.add('open');f.username.focus();
}
function renderBreadcrumb(){
  var b=$('#breadcrumb');b.innerHTML='';
  var parts=state.path?state.path.split('/').filter(Boolean):[];
  var home=el('button','',t('gallery'));home.onclick=function(){state.path='';load();};b.appendChild(home);
  var acc='';
  parts.forEach(function(p){
    b.appendChild(el('span','sep','/'));acc=acc?acc+'/'+p:p;
    var cur=acc;
    var btn=el('button','',p);btn.onclick=function(){state.path=cur;load();};b.appendChild(btn);
  });
}
function cardThumb(m){
  var im=el('img','thumb');im.loading='lazy';im.alt=m.name;
  im.src=mediaUrl(m,'icon');
  var big=mediaUrl(m,'320');
  im.onerror=function(){if(im.src!==big){im.src=big;}else{im.style.visibility='hidden';}};
  return im;
}
function renderGallery(cw){
  var dir=cw.directory||{};
  state.dirs=dir.directories||[];
  state.media=dir.media||[];
  var main=$('#content');main.innerHTML='';renderBreadcrumb();
  var tb=el('div','toolbar');
  tb.appendChild(el('h2','',dir.name||t('gallery')));
  tb.appendChild(el('span','badge',state.media.length+' '+t('items')));
  tb.appendChild(el('div','spacer'));
  var ri=el('button','icon-btn','↻ '+t('reindex'));ri.onclick=async function(){try{await apiReq('/admin/jobs/run',{method:'POST'});toast('Indexing done');load();}catch(e){toast(e.message,true);}};
  tb.appendChild(ri);
  main.appendChild(tb);
  var grid=el('div','grid');
  state.dirs.forEach(function(d){
    var c=el('div','card');
    var th=el('div','dirthumb');th.innerHTML='<svg viewBox="0 0 24 24"><path d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z"/></svg>';
    if(d.cache&&d.cache.cover){var im=cardThumb(d.cache.cover);im.className='thumb';th.innerHTML='';th.appendChild(im);}
    c.appendChild(th);
    var meta=el('div','meta');meta.appendChild(el('div','name',d.name));
    var sub=el('div','sub');sub.appendChild(el('span','',(d.cache?d.cache.recursiveMediaCount:0)+' '+t('items')));meta.appendChild(sub);c.appendChild(meta);
    c.onclick=function(){state.path=dirUrl(d);load();};
    grid.appendChild(c);
  });
  state.media.forEach(function(m,i){
    var c=el('div','card'+(m.metadata&&m.metadata.video?' video':''));
    c.appendChild(cardThumb(m));
    var meta=el('div','meta');meta.appendChild(el('div','name',m.name));
    var sub=el('div','sub');sub.appendChild(el('span','',fmtDate(m.metadata&&m.metadata.creationDate)||fmtSize(m.metadata&&m.metadata.fileSize)));
    if(m.metadata&&m.metadata.video)sub.appendChild(el('span','','▶'));
    meta.appendChild(sub);c.appendChild(meta);
    c.onclick=function(){openLightbox(i);};
    grid.appendChild(c);
  });
  if(!state.dirs.length&&!state.media.length){
    var e=el('div','empty');e.innerHTML='<svg viewBox="0 0 24 24"><path d="M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z"/></svg><div>'+t('noResults')+'</div>';
    main.appendChild(e);return;
  }
  main.appendChild(grid);
}
function renderSearch(sr){
  state.media=sr.media||[];state.dirs=[];
  var main=$('#content');main.innerHTML='';
  var tb=el('div','toolbar');tb.appendChild(el('h2','',t('search')));tb.appendChild(el('span','badge',state.media.length+' '+t('items')));
  if(sr.resultOverflow)tb.appendChild(el('span','badge','overflow'));
  main.appendChild(tb);
  var grid=el('div','grid');
  state.media.forEach(function(m,i){
    var c=el('div','card');c.appendChild(cardThumb(m));
    var meta=el('div','meta');meta.appendChild(el('div','name',m.name));
    meta.appendChild(el('div','sub',mediaPath(m).split('/').slice(0,-1).join('/')));c.appendChild(meta);
    c.onclick=function(){openLightbox(i);};grid.appendChild(c);
  });
  if(!state.media.length)main.appendChild(el('div','empty',t('noResults')));else main.appendChild(grid);
}
function openLightbox(i){
  if(i<0||i>=state.media.length)return;
  state.lightboxIndex=i;stopSlideshow();
  var m=state.media[i],md=m.metadata||{};
  var box=$('#lightbox');box.classList.add('open');
  var bar=$('#lbbar');bar.innerHTML='';
  bar.appendChild(el('div','title',m.name));bar.appendChild(el('div','spacer'));
  var dl=el('a','icon-btn',t('download'));dl.href=mediaUrl(m);dl.download=m.name;bar.appendChild(dl);
  var sl=el('button','icon-btn','▶ '+t('slideshow'));sl.onclick=toggleSlideshow;bar.appendChild(sl);
  var cl=el('button','icon-btn','✕');cl.onclick=closeLightbox;bar.appendChild(cl);
  var wrap=$('#lbimg');wrap.innerHTML='';
  if(md.video){var v=el('video');v.src=mediaUrl(m);v.controls=true;wrap.appendChild(v);}
  else{var im=el('img');im.src=mediaUrl(m);wrap.appendChild(im);}
  var prev=el('button','lb-nav prev','‹');prev.onclick=function(){openLightbox((i-1+state.media.length)%state.media.length);};wrap.appendChild(prev);
  var next=el('button','lb-nav next','›');next.onclick=function(){openLightbox((i+1)%state.media.length);};wrap.appendChild(next);
  var info=$('#lbinfo');info.innerHTML='';info.appendChild(el('h4','','Info'));
  function kv(k,v){if(v===undefined||v===null||v==='')return;var r=el('div','kv');r.appendChild(el('span','',k));r.appendChild(el('span','',String(v)));info.appendChild(r);}
  kv(t('date'),fmtDate(md.creationDate));
  kv(t('size'),(md.size?md.size.width+' × '+md.size.height+' · ':'')+fmtSize(md.fileSize));
  if(md.cameraData){var c=md.cameraData;var cam=c.model||c.make||'';if(c.make&&c.model&&c.model.indexOf(c.make)!==0)cam=c.make+' '+c.model;kv(t('camera'),cam);kv('Lens',c.lens);kv('ISO',c.ISO);if(c.fStop)kv('F-stop','f/'+c.fStop);if(c.exposure)kv('Exposure',c.exposure+'s');if(c.focalLength)kv('Focal',c.focalLength+'mm');}
  if(md.positionData&&md.positionData.GPSData){var g=md.positionData.GPSData;kv('GPS',(+g.latitude).toFixed(6)+', '+(+g.longitude).toFixed(6));}
  if(md.rating)kv('Rating','★'.repeat(md.rating));
  if(md.title)kv('Title',md.title);
  if(md.caption)kv('Caption',md.caption);
  if(md.keywords&&md.keywords.length){
    info.appendChild(el('h4','',t('keywords')));
    var tags=el('div','tags');
    md.keywords.forEach(function(k){var s=el('span','tag',k);s.onclick=function(){closeLightbox();doSearch(k);};tags.appendChild(s);});
    info.appendChild(tags);
  }
}
function closeLightbox(){stopSlideshow();$('#lightbox').classList.remove('open');}
function toggleSlideshow(){if(state.slideshow){stopSlideshow();return;}state.slideshow=setInterval(function(){openLightbox((state.lightboxIndex+1)%state.media.length);},3500);}
function stopSlideshow(){if(state.slideshow){clearInterval(state.slideshow);state.slideshow=null;}}
function doSearch(text){
  state.view='search';state.filter=text;
  renderNav();
  var q=text.trim();
  if(!q){state.path='';state.view='gallery';renderNav();load();return;}
  var dto;
  try{dto=JSON.parse(q);}catch(e){dto={type:100,value:q};}
  $('#content').innerHTML='<div class="spinner"></div>';
  apiReq('/search/'+encodeURIComponent(JSON.stringify(dto))).then(renderSearch).catch(function(e){$('#content').innerHTML='';toast(e.message,true);});
}
async function renderAlbums(){
  var main=$('#content');main.innerHTML='';
  var tb=el('div','toolbar');tb.appendChild(el('h2','',t('albums')));tb.appendChild(el('div','spacer'));
  if(state.me&&state.me.role>=4){var cr=el('button','btn primary','+ '+t('create'));cr.onclick=async function(){var n=prompt('Album name');if(!n)return;try{await apiReq('/albums',{method:'POST',json:{name:n}});renderAlbums();}catch(e){toast(e.message,true);}};tb.appendChild(cr);}
  main.appendChild(tb);
  try{state.albums=await apiReq('/albums');}catch(e){main.appendChild(el('div','empty',e.message));return;}
  if(!state.albums.length){main.appendChild(el('div','empty',t('noResults')));return;}
  var grid=el('div','grid');
  state.albums.forEach(function(a){
    var c=el('div','card');var th=el('div','dirthumb');
    th.innerHTML='<svg viewBox="0 0 24 24"><path d="M12 2l2.9 6.3 6.9.8-5.1 4.7 1.4 6.8L12 17.3 5.9 20.6l1.4-6.8L2.2 9.1l6.9-.8z"/></svg>';
    c.appendChild(th);
    var meta=el('div','meta');meta.appendChild(el('div','name',a.name));meta.appendChild(el('div','sub',(a.media||[]).length+' '+t('items')));c.appendChild(meta);
    c.onclick=function(){state.media=a.media||[];state.view='search';renderNav();renderSearch({media:state.media});};
    grid.appendChild(c);
  });
  main.appendChild(grid);
}
async function renderShares(){
  var main=$('#content');main.innerHTML='';
  var tb=el('div','toolbar');tb.appendChild(el('h2','',t('shares')));tb.appendChild(el('div','spacer'));
  var cr=el('button','btn primary','+ '+t('create'));cr.onclick=async function(){
    var q=prompt('Search query (leave blank for all photos)','');
    if(q===null)return;
    var p=prompt('Password (optional)','');
    var dto=q.trim()?({type:100,value:q.trim()}):{};
    try{var s=await apiReq('/share',{method:'POST',json:{query:dto,password:p||''}});toast('Key: '+s.sharingKey);renderShares();}catch(e){toast(e.message,true);}
  };tb.appendChild(cr);main.appendChild(tb);
  var p=$('#content');
  try{state.shares=await apiReq('/share/listAll');}catch(e){p.appendChild(el('div','empty',e.message));return;}
  if(!state.shares.length){p.appendChild(el('div','empty',t('noResults')));return;}
  var box=el('div','panel');var tbl=el('table');tbl.innerHTML='<tr><th>Key</th><th>Link</th><th>Created</th></tr>';
  state.shares.forEach(function(s){
    var tr=el('tr');var td1=el('td','',s.sharingKey);
    var td2=el('td');var a=el('a','',base+'/share/'+s.sharingKey);a.href=base+'/share/'+s.sharingKey;td2.appendChild(a);
    tr.appendChild(td1);tr.appendChild(td2);tr.appendChild(el('td','',fmtDate(s.created)));tbl.appendChild(tr);
  });box.appendChild(tbl);p.appendChild(box);
}
async function renderAdmin(){
  var main=$('#content');main.innerHTML='<div class="spinner"></div>';
  try{
    var st=await apiReq('/admin/statistic');
    main.innerHTML='';
    var s=el('div','stats');
    [['photos',st.photoCount],['videos',st.videoCount],['folders',st.directoryCount],['users',st.userCount]].forEach(function(x){var d=el('div','stat');d.appendChild(el('div','n',x[1]));d.appendChild(el('div','l',t(x[0])));s.appendChild(d);});
    main.appendChild(s);
    var p=el('div','panel');p.appendChild(el('h3','',t('settings')));
    var row=el('div','toolbar');
    var ri=el('button','btn primary','↻ '+t('reindex'));ri.onclick=async function(){try{await apiReq('/admin/jobs/run',{method:'POST'});toast('Indexing done');renderAdmin();}catch(e){toast(e.message,true);}};row.appendChild(ri);
    var um=el('button','btn',t('users'));um.onclick=showUsers;row.appendChild(um);
    var cfgBtn=el('button','btn','config.json');cfgBtn.onclick=async function(){
      var c=await apiReq('/settings');var ta=el('textarea');ta.rows=16;ta.value=JSON.stringify({Server:{port:c.Server.port,applicationTitle:c.Server.applicationTitle,authenticationRequired:c.Users.authenticationRequired},Gallery:c.Gallery},null,2);
      var d=$('#dialog');d.innerHTML='';d.appendChild(el('h3','','config.json'));d.appendChild(ta);
      var rr=el('div','row');var ca=el('button','btn',t('cancel'));ca.onclick=function(){$('#modal').classList.remove('open');};
      var sv=el('button','btn primary',t('save'));sv.onclick=async function(){try{var patch=JSON.parse(ta.value);await apiReq('/settings',{method:'PUT',json:patch});$('#modal').classList.remove('open');toast('Saved');}catch(e){toast(e.message,true);}};
      rr.appendChild(ca);rr.appendChild(sv);d.appendChild(rr);$('#modal').classList.add('open');
    };row.appendChild(cfgBtn);p.appendChild(row);main.appendChild(p);
  }catch(e){main.innerHTML='';main.appendChild(el('div','empty',e.message));}
}
async function showUsers(){
  var users=await apiReq('/user/list');
  var d=$('#dialog');d.innerHTML='';d.appendChild(el('h3','',t('users')));
  var tbl=el('table');tbl.innerHTML='<tr><th>Name</th><th>Role</th><th></th></tr>';
  users.forEach(function(u){
    var tr=el('tr');tr.appendChild(el('td','',u.name));
    var td=el('td');var sel=el('select');[1,2,3,4,5].forEach(function(r){var o=el('option','',r);o.value=r;if(r===u.role)o.selected=true;sel.appendChild(o);});
    sel.onchange=async function(){try{await apiReq('/user/'+u.id+'/role',{method:'POST',json:{role:+sel.value}});toast('Saved');}catch(e){toast(e.message,true);}};
    td.appendChild(sel);tr.appendChild(td);
    var del=el('td');var b=el('button','btn danger','✕');b.onclick=async function(){if(!confirm('Delete '+u.name+'?'))return;try{await apiReq('/user/'+u.id,{method:'DELETE'});showUsers();}catch(e){toast(e.message,true);}};del.appendChild(b);tr.appendChild(del);
    tbl.appendChild(tr);
  });d.appendChild(tbl);
  var f=el('div','field');f.style.marginTop='12px';f.appendChild(el('label','','New user'));
  var n=el('input');n.placeholder=t('username');f.appendChild(n);d.appendChild(f);
  var pw=el('div','field');pw.appendChild(el('label','',t('password')));var p=el('input');p.type='password';pw.appendChild(p);d.appendChild(pw);
  var row=el('div','row');var ca=el('button','btn',t('cancel'));ca.onclick=function(){$('#modal').classList.remove('open');};
  var cr=el('button','btn primary',t('create'));cr.onclick=async function(){try{await apiReq('/user',{method:'PUT',json:{name:n.value,password:p.value,role:3}});showUsers();toast('Created');}catch(e){toast(e.message,true);}};
  row.appendChild(ca);row.appendChild(cr);d.appendChild(row);$('#modal').classList.add('open');
}
async function load(){
  var main=$('#content');
  try{
    if(state.view==='gallery'){
      main.innerHTML='<div class="spinner"></div>';
      var p=state.path?('/'+state.path.split('/').map(encodeURIComponent).join('/')):'';
      renderGallery(await apiReq('/gallery/content'+p));
    }else if(state.view==='albums') await renderAlbums();
    else if(state.view==='shares') await renderShares();
    else if(state.view==='admin') await renderAdmin();
  }catch(e){
    main.innerHTML='';
    main.appendChild(el('div','empty',e.message));
    if(!state.me&&/authoris|auth|401/i.test(e.message))showLogin();
  }
}
async function whoami(){try{state.me=await apiReq('/user/me');}catch(e){state.me=null;}}
document.addEventListener('keydown',function(e){
  if(!$('#lightbox').classList.contains('open'))return;
  if(e.key==='Escape')closeLightbox();
  if(e.key==='ArrowLeft')openLightbox((state.lightboxIndex-1+state.media.length)%state.media.length);
  if(e.key==='ArrowRight')openLightbox((state.lightboxIndex+1)%state.media.length);
});
$('#modal').addEventListener('click',function(e){if(e.target===this)this.classList.remove('open');});
$('#loginModal').addEventListener('click',function(e){if(e.target===this)this.classList.remove('open');});
$('#searchForm').addEventListener('submit',function(e){e.preventDefault();doSearch($('#searchInput').value);});
$('#langSelect').addEventListener('change',function(e){document.cookie='pigallery2-lang='+encodeURIComponent(e.target.value)+'; Path='+(base||'/')+'; Max-Age=31536000; SameSite=Lax';location.reload();});
(async function(){
  $('#langSelect').value=lang;
  await whoami();
  var hash=location.hash||'';
  if(hash.indexOf('#share/')===0){try{
    var key=hash.slice(7);var r=await apiReq('/share/'+encodeURIComponent(key),{method:'POST',json:{}});
    state.me=await apiReq('/user/me');renderNav();renderSearch(r.searchResult||{});return;
  }catch(e){toast(e.message,true);}}
  renderNav();load();
})();
})();
"##;

pub fn index_html(state: &AppState) -> String {
    let title = state.cfg.str("Server.applicationTitle", "PiGallery 2");
    let custom_head = state.cfg.str("Server.customHTMLHead", "");
    let theme = state.cfg.theme_css();
    let boot = Value::obj();
    let mut b = boot;
    b.set("urlBase", Value::Str(state.cfg.url_base()));
    b.set("apiPath", Value::Str(state.cfg.api_path()));
    b.set("version", Value::Str(crate::config::APP_VERSION.to_string()));
    let boot_json = json::stringify(&b);
    let boot_json = boot_json.replace('<', "\\u003c");

    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<link rel="stylesheet" href="{base}app.css">
<style>{theme}</style>
{custom_head}
</head>
<body>
<header>
  <div class="brand">
    <svg viewBox="0 0 24 24"><path d="M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z"/></svg>
    <span>{title}</span>
  </div>
  <form class="search" id="searchForm">
    <svg class="ico" viewBox="0 0 24 24"><path d="M15.5 14h-.79l-.28-.27A6.47 6.47 0 0016 9.5 6.5 6.5 0 109.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z"/></svg>
    <input id="searchInput" type="search" placeholder="Search keywords, filenames, directories…" autocomplete="off">
  </form>
  <nav id="nav"></nav>
  <select id="langSelect" class="icon-btn" title="Language">
    <option value="en">EN</option>
    <option value="zh-CN">中文</option>
  </select>
  <div id="userbox" style="display:flex;gap:6px;align-items:center"></div>
</header>
<main>
  <div class="breadcrumb" id="breadcrumb"></div>
  <div id="content"><div class="spinner"></div></div>
</main>
<div class="modal" id="lightbox">
  <div class="lightbox">
    <div class="lb-bar" id="lbbar"></div>
    <div class="lb-body">
      <div class="lb-img-wrap" id="lbimg"></div>
      <div class="lb-info" id="lbinfo"></div>
    </div>
  </div>
</div>
<div class="modal" id="modal"><div class="dialog" id="dialog"></div></div>
<div class="modal" id="loginModal"><div class="dialog" id="loginDialog"></div></div>
<div class="toast" id="toast"></div>
<script>window.PIGALLERY_CONFIG={boot_json};</script>
<script src="{base}app.js"></script>
</body>
</html>"##,
        title = title,
        base = state.cfg.url_base(),
        theme = theme,
        custom_head = custom_head,
        boot_json = boot_json
    )
}

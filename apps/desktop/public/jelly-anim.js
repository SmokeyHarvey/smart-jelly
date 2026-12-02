/* Jelly, animated, for the notch island.
 *
 * Derived from an earlier `jelly-voice` element, with exactly two
 * changes and the shader untouched:
 *
 *   - its five decorative voice bars are removed. They loop on a timer;
 *     the notch already draws bars from the REAL microphone level, and two
 *     sets of bars saying different things is worse than one saying the
 *     truth.
 *   - `:host` fills its slot instead of a fixed 280px, because the notch
 *     gives it about twenty.
 *
 * `paused` freezes it. The notch sets that whenever the conversation is
 * idle, so the WebGL loop only runs while someone is actually talking --
 * this window is on screen permanently and a 60fps loop behind it would
 * cost battery all day for nothing.
 *
 * It falls back to a plain <img> where WebGL is unavailable, which is
 * their own code and the right behaviour here too.
 */
/* Dependency-free animated Jelly element. Its canvas stays transparent. */
class JellyVoice extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const root = this.attachShadow({mode:'open'});
    root.innerHTML = `<style>:host{display:inline-block;width:100%;aspect-ratio:1}canvas{display:block;width:100%;height:100%}</style><canvas role="img" aria-label="Jelly"></canvas>`;
    const canvas = root.querySelector('canvas');
    const gl = canvas.getContext('webgl', {alpha:true, premultipliedAlpha:true, antialias:true});
    const src = this.getAttribute('src') || '/jelly-logo.png';
    if (!gl) {root.innerHTML = `<style>img{width:100%;height:auto}</style>`; const img = new Image(); img.src=src; img.alt='Jelly'; root.append(img); return;}
    const shader = (type, code) => {const s=gl.createShader(type);gl.shaderSource(s,code);gl.compileShader(s);if(!gl.getShaderParameter(s,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(s));return s;};
    const program=gl.createProgram();
    gl.attachShader(program,shader(gl.VERTEX_SHADER,`
      attribute vec2 p; varying vec2 uv; uniform float time;
      void main(){
        uv=p; float t=time; vec2 q=p-0.5;
        float tail=smoothstep(0.55,0.81,p.y);
        // Smooth syllable groups rather than a mechanical on/off bounce.
        float phrase=0.55+0.45*sin(t*2.0943951);
        float syllable=sin(t*12.5663706)*0.55+sin(t*18.8495559)*0.30+sin(t*6.2831853)*0.15;
        float pulse=syllable*phrase;
        // Speech-like syllables softly stretch the dome; the tails follow.
        q.x*=1.0+0.075*pulse*(1.0-tail);
        q.y*=1.0-0.06*pulse;
        q.x+=tail*0.017*sin(t*6.2831853-p.y*7.0)*phrase;
        q.y+=tail*0.014*sin(t*9.424778-p.y*5.0+p.x*4.0)*phrase;
        float angle=0.018*sin(t*0.785398);
        q=mat2(cos(angle),-sin(angle),sin(angle),cos(angle))*q;
        q.y+=0.022*sin(t*1.5707963-0.7);
        q.x+=0.008*sin(t*0.785398);
        gl_Position=vec4(q.x*2.0,-q.y*2.0,0,1);
      }`));
    gl.attachShader(program,shader(gl.FRAGMENT_SHADER,`precision mediump float; varying vec2 uv;uniform sampler2D art;void main(){gl_FragColor=texture2D(art,uv);}`));
    gl.linkProgram(program);if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program));gl.useProgram(program);
    const points=[];const n=64;
    for(let y=0;y<n;y++)for(let x=0;x<n;x++){const a=x/n,b=y/n,c=(x+1)/n,d=(y+1)/n;points.push(a,b,c,b,a,d,a,d,c,b,c,d);}
    const buffer=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,buffer);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array(points),gl.STATIC_DRAW);
    const attr=gl.getAttribLocation(program,'p');gl.enableVertexAttribArray(attr);gl.vertexAttribPointer(attr,2,gl.FLOAT,false,0,0);
    const texture=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_S,gl.CLAMP_TO_EDGE);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.LINEAR);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.LINEAR);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL,true);
    const clock=gl.getUniformLocation(program,'time');
    const media=matchMedia('(prefers-reduced-motion: reduce)');let visible=true,loaded=false;
    const draw=(ms)=>{if(!this.isConnected)return;const size=Math.min(1024,Math.max(1,Math.round(this.getBoundingClientRect().width*Math.min(devicePixelRatio,2))));if(canvas.width!==size){canvas.width=canvas.height=size;gl.viewport(0,0,size,size);}gl.clearColor(0,0,0,0);gl.clear(gl.COLOR_BUFFER_BIT);gl.uniform1f(clock,media.matches||this.hasAttribute('paused')?0:ms/1000);gl.drawArrays(gl.TRIANGLES,0,points.length/2);};
    const tick=ms=>{if(loaded&&visible&&!document.hidden)draw(ms);this.frame=requestAnimationFrame(tick);};
    this.observer=new IntersectionObserver(entries=>{visible=entries[0].isIntersecting;});this.observer.observe(this);
    const img=new Image();img.onload=()=>{gl.bindTexture(gl.TEXTURE_2D,texture);gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,img);loaded=true;this.frame=requestAnimationFrame(tick);};img.src=src;
    this.cleanup=()=>{img.onload=null;gl.deleteTexture(texture);gl.deleteBuffer(buffer);gl.deleteProgram(program);};
  }
  disconnectedCallback(){cancelAnimationFrame(this.frame);this.observer?.disconnect();this.cleanup?.();}
}
customElements.define('jelly-anim', JellyVoice);

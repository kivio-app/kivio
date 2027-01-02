#version 300 es
precision highp float;
uniform vec2 pixels;
uniform vec2 bounds;  // logical size, including eight px of side padding
uniform vec4 rail;    // origin, last effort, mode (or offscreen), radius
uniform vec4 lens;    // position, press, velocity, time
uniform vec4 state;   // level, dark, antialiasing radius, track height / 2
uniform vec3 reaction; // intensity change, drag, spring
uniform vec3 tint[4];
out vec4 color;
const vec3 WHITE=vec3(1.);
float sat(float x){ return clamp(x,0.,1.); }
float square(float x){return x*x;}
float gauss(float x){return exp(-x*x);}
float band(float x,float w){ return 1.-smoothstep(-w,w,x); }
vec3 screenBlend(vec3 a,vec3 b,float t){return 1.-(1.-a)*(1.-b*t);}
float weight(float at){return 1.-smoothstep(0.,1.,abs(state.x-at));}
// The contours drift beneath a stationary glass boundary.

float field(vec2 p,vec2 center,vec2 radius) {
  vec2 v=(p-center)/radius;
  return exp(-dot(v,v));
}
vec3 radiance(float x,float y,float t,float activity){
  x=sat(x);
  float origin=rail.x; vec2 p=vec2(x,y);
  float low=weight(1.), med=weight(2.), hi=weight(3.), rose=weight(4.);
  float gold=weight(5.), blue=weight(6.), loop=weight(7.);
  float a=t*1.06;
  float ca=cos(a),sa=sin(a);
  float roll=.5+.5*cos(3.1*x-t*1.25);
  float cycle=.5+.5*sin(t*1.68);
  float phase=low*.42*sin(t*.87)+med*(.6*sin(t*.98-3.8*x))+hi*.58*sa+
    rose*(.45*sin(t*1.5-3.*x)+.25*cos(7.*x+t))+gold*.48*cos(t*1.81-1.5*x)+
    blue*.65*sin(6.5*x-t*1.72)+loop*.75*cos(a);
  float spin= .82*ca*hi+.44*sin(a)*rose+.36*sin(1.4*t)*gold+.35*(roll-.5)*med+loop*sin(a);
  p.x+=.032*spin*y + .045*activity*lens.z;
  p.y+=phase*.36 + .16*activity*sin(x*3.3+t);
  float breath=low*.19*sin(t*.88)+gold*.17*sin(t*1.82)+.078*activity;

  float wind=field(p,vec2(.57+.31*cos(t*1.49),.32*sin(a)),vec2(.26,1.5));
  vec3 first=tint[0],mid=tint[1],end=tint[2],pearl=tint[3];
  vec3 c;
  // The fill is three depths of pigment seen through a moving, refracting
  // medium. The gradients stay broad even on the shortest active level.
  float span=sat((lens.x-origin)/(rail.y-origin));
  float body=1.-weight(0.);
  vec3 night=first*(.74+.095*gold);
  vec3 cold=mix(mid,vec3(.11,.43,1.),hi*.86+loop*.52);
  cold=mix(cold,vec3(.00,.78,.87),low*.63+med*.52);
  cold=mix(cold,vec3(.44,.21,.96),rose*.82);
  cold=mix(cold,vec3(.84,.13,.25),gold*.9);
  vec3 edge=mix(end,vec3(.65,.38,1.),hi*.55);
  edge=mix(edge,vec3(.99,.84,.27),gold*.76);
  edge=mix(edge,vec3(.77,.92,1.),blue*.75);
  edge=mix(edge,vec3(.38,.92,1.),loop*.86);
  // Keep temporal phases independent of the mode. Vary velocities by
  // blending displacements instead of jumping the clock between modes.
  float tide=low*.25*sin(.85*t)+med*.77*sin(.72*t)+hi*.8*ca+
    rose*.86*cos(1.23*t)+gold*.88*sin(1.31*t)+blue*.94*sin(1.36*t)+loop*sa;
  float fold=low*.32*cos(.69*t)+med*.58*cos(.78*t)+hi*.76*sa+
    rose*.82*sin(1.48*t)+gold*.77*cos(1.58*t)+blue*.89*ca+loop*cos(1.36*t);
  vec2 uv=vec2(x*(2.6+4.35*span),y*.89);
  float push=clamp(lens.z,-1.,1.)*.46*activity;
  uv.x+=.56*tide+.21*y*fold+.22*sin(1.4*uv.x+.96*y+.74*fold)+push;
  uv.y+=.51*sin(1.18*uv.x+.68*tide)+.47*fold+.13*cos(2.97*uv.x+.7*fold);
  vec2 v=uv+vec2(.26*cos(uv.x*1.46-uv.y*1.29+tide),
                 .31*sin(uv.y*1.54+uv.x*1.61-fold));
  float plume=.64*sin(1.22*v.x+.86*v.y-.46*tide)
      +.26*cos(2.13*v.x-1.83*v.y+fold)+.10*sin(4.37*v.x+1.83*v.y-.9*fold);
  float farField=field(p,vec2(.25+.17*tide,-.36+.48*fold),vec2(.35,1.01));
  float turn=.56+.43*cos(1.56*uv.x+1.95*uv.y+.75*fold);
  float nearField=field(p,vec2(.74-.15*fold,.42+.49*tide),vec2(.35,1.07));
  float under=field(p,vec2(.43+.22*fold,.85+.18*tide),vec2(.43,.76));
  float veil=.5+.5*sin(1.09*v.x-2.14*v.y+.65*fold+.35*plume);
  float soft=smoothstep(-.77,.92,plume);
  float hueShift=sat(.36+.8*(x-.4)+.26*fold-.25*plume);
  c=mix(night,mid,sat(.13+.35*soft+.32*nearField+.13*phase+.78*breath));
  c=mix(c,cold,sat(.13+.59*farField+.39*turn*soft+.18*under-.19*x));
  c=mix(c,night,sat(.48*(1.-soft)*(1.-nearField)+.12*turn));
  vec3 pigment=mix(cold,edge,hueShift);
  c=mix(c,pigment,sat(.28*veil+.49*smoothstep(-.69,.78,plume+.24*y)));
  c=mix(c,edge,sat(.6*nearField+.28*under*veil+.19*smoothstep(.24,.95,veil)*x+.1*x));
  // Light diffuses over a broad area; there is no stroke, spark or particle.
  float glow=.36*nearField*veil+.26*under*soft+.25*farField*turn+.14*nearField*nearField;
  c=screenBlend(c,mix(cold,pearl,hueShift),sat(glow+.09*activity+.055*reaction.x)*body);
  // Thin suspended layers travel on the same current, with a smaller
  // parallax than the core. Only their overlapping volumes catch light.
  float offset=low*2.12+med*1.46+rose*3.6+gold*1.68+loop*4.38;
  vec2 flow=vec2(x*(3.15+8.2*span)+offset,1.50*y);
  flow.x+=.72*tide+push+.27*sin(flow.y*1.32+fold-.8*flow.x);
  flow.y+=.68*fold+.51*sin(.89*flow.x-.78*tide+.6*y);
  vec2 warp=flow+vec2(.46*sin(1.27*flow.x+.9*flow.y-.82*fold),
                      .38*cos(1.34*flow.x-.79*flow.y+.66*tide));
  vec2 fine=warp+.24*vec2(sin(2.19*warp.y+1.24*warp.x-.97*tide),
                          cos(2.38*warp.x-1.39*warp.y-.91*fold));
  float cloud=.61*sin(1.15*fine.x+1.81*fine.y+.64*fold)
        +.29*cos(1.94*fine.x-.9*fine.y+1.28*tide)
        +.15*cos(3.14*fine.y+3.2*fine.x+fold)
        +.06*sin(5.54*fine.y-5.67*fine.x);
  float airy=.5+.5*cos(1.48*flow.x-.74*flow.y+.58*cos(2.66*flow.y+fold)+.82*fold);
  float eddy=.6*cos(2.95*warp.y+1.8*fine.x+1.7*cloud-.54*fold)+.4*sin(2.99*warp.x+2.4*fine.y+.75*tide);
  float inkWell=smoothstep(-.87,.58,cloud-.17*eddy)*(.41+.59*veil);
  float silver=smoothstep(-.11,1.,-cloud)*(.32+.68*turn);
  float lip=gauss((cloud+.34)/.43)*(.43+.48*soft);
  float cover=body*(.80+.20*smoothstep(.0,.24,span));
  vec3 haze=mix(cold,edge,sat(.2+.79*x+.16*fold+.15*cloud));
  c=mix(c,night,(.38*inkWell+.135*(1.-veil)+.06*(1.-turn))*cover);
  c=mix(c,haze,.32*silver*cover);
  c=mix(c,mix(edge,pearl,.34),smoothstep(.0,.96,eddy)*.25*airy*cover);
  c=screenBlend(c,mix(haze,pearl,.46),(.29*silver+.15*lip+.09*airy*soft)*cover);
  c=mix(c,night,.125*square(y)*body);
  c=mix(c,pearl,.09*smoothstep(.34,.95,plume)*veil);
  c=mix(c,pearl,sat(.24*blue*wind+.12*gold*cycle+.095*med*roll));
  c=mix(c,pearl,.53*loop*field(p,vec2(.48+.36*ca,.74*sa),vec2(.26,1.16)));
  c=mix(c,end,.42*loop*field(p,vec2(.48-.36*ca,-.74*sa),vec2(.3,1.16)));
  return mix(c,mid,.64*weight(0.));
}

void main(){
  // Coordinates entering the shader are logical px, independent of display DPI.
  vec2 p=(gl_FragCoord.xy/pixels-vec2(0.,.5))*vec2(bounds.x,-bounds.y)-vec2(8.,0.);
  float origin=rail.x, end=rail.y, mode=rail.z, r=rail.w;
  float at=lens.x, press=lens.y, t=lens.w, dark=state.y, aa=state.z, h=state.w;
  float nearMode=smoothstep(mode-2.08*r,mode-.35*r,at);
  float opacity=0.;
  vec3 c=vec3(0.);
  float lift=1.+.024*press+.022*reaction.z;
  float R=r*lift;
  vec2 d=p-vec2(at,0.);

  float dl=length(d);
  float depth=1.-smoothstep(.93,1.1,dl/R);
  float radius=min(1.,dl/R);
  // Refract the same material under the lens. The displacement increases
  // towards a sloped rim, with a clearer centre while the pointer is down.
  float theta=asin(min(.999,radius));
  float deflect=theta-asin(sin(theta)/1.47);
  vec2 normal=d/max(.001,dl);
  vec2 sampleAt=p-normal*(3.7+1.05*press)*tan(deflect)*depth;
  sampleAt.y+=depth*1.08*lens.z;
  float blur=depth*(.97-.47*press);
  float trackX=clamp(sampleAt.x,origin-r+h,end+r-h);
  float trackDist=length(sampleAt-vec2(trackX,0.))-h;
  float front=min(at,end+r);
  float fillEnd=min(front,end);
  float trackA=band(trackDist,aa+blur*3.4);
  if(trackA>.0){
    float u=(sampleAt.x-origin+r)/max(1.,front-origin+r);
    float v=sampleAt.y/h;
    // The coloured band has a rounded cap centred on the stop. Its outside
    // edge stays within the thumb. No cut between two half-discs at x=at.
    float endD=length(vec2(max(0.,sampleAt.x-fillEnd),sampleAt.y))-h;
    float filled=band(endD,aa+.9*blur);
    filled*=smoothstep(origin,origin+.82*r,at);
    if(at>=end)filled=1.;
    opacity=trackA*filled;
    if(opacity>0.){
      c=radiance(u,v,t,reaction.y);
      c=mix(c,WHITE,.055*(1.-smoothstep(-1.,-.52,v)));
    }
  }
  vec3 pearl=mix(vec3(.934,.913,.941),vec3(.189,.188,.259),dark);
  if(dl<R+aa){
    float A=band(dl-R,aa);
    // Curvature collects a broad sample from the selected side across
    // the entire lens. The index is still the centre of the circle.
    vec2 uv=(sampleAt-vec2(at,0.))/R;
    float ax=dot(uv,vec2(.52,.85));
    float caustic=gauss((radius-.78)/.32)*smoothstep(-.18,.98,ax);
    vec3 transmitted=radiance(.83+.15*uv.x,.88*uv.y,t,reaction.y);
    vec3 tintGlass=mix(tint[2],transmitted,.39);
    vec3 through=mix(pearl,tintGlass,.52+.13*press+.05*dark);
    through=mix(through,mix(pearl,c,opacity),(.15+.11*press)*(1.-.56*radius));
    through=mix(through,tint[3],.105*gauss((uv.y+.49)/.63)+.24*caustic);
    through=mix(through,WHITE,(.115+.11*gauss((ax+.58)/.29)+.04*radius)*(1.-.76*dark));
    through=mix(through,mix(pearl,tint[2],.36),weight(0.)*.91);
    vec3 infinity=mix(tint[0],tint[2],sat(.69+.32*d.y/R+.09*sin(t*2.)));
    through=mix(through,infinity,nearMode*.98);
    c=mix(c,through,A);
    opacity=max(opacity,A);
  }
  // Curved dielectric rim. Key and bounce light fall on opposite quarters.
  if(dl<R+aa && dl>0.){
    float edge=R-dl;
    float mask=smoothstep(-aa,aa,edge);
    vec2 n=normal;
    vec2 key=normalize(vec2(-.54+.19*lens.z,-.81));
    float spec=max(dot(n,key),0.);
    float bounce=max(0.,dot(n,-key));
    float rim=pow(1.-max(0.,edge/R),5.);
    float side=gauss((edge-.27)/.46);
    c=mix(c,mix(vec3(.41,.32,.59),vec3(.79,.76,.92),dark),mask*side*(.27+.15*spec));
    float keyLight=.78*pow(spec,3.2)*gauss((edge-.95)/(.24+aa*.45));
    float underside=.48*pow(bounce,.65)*gauss((edge-.75)/.58);
    float haze=.28*gauss((edge-1.25)/1.65)*(spec+.85*bounce);
    float surface=sat(keyLight+underside+haze+.18*rim+.24*side*max(0.,-n.x));
    c=screenBlend(c,vec3(.985,.974,1.),mask*surface*(1.-dark*.27));
  }
  color=vec4(c*opacity,opacity);
}

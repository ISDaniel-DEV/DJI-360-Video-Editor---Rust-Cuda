// Linear-light color pass. Data layout matches parameters() in grading.rs.
@group(0) @binding(0) var<storage, read> src: array<vec2u>;
@group(0) @binding(1) var<storage, read_write> dst: array<vec2u>;
@group(0) @binding(2) var<storage, read> p: array<f32>;
@group(0) @binding(3) var<storage, read_write> plane: array<vec2f>;
@group(0) @binding(4) var<storage, read_write> tmp: array<vec2f>;
@group(0) @binding(5) var<storage, read_write> fine: array<f32>;
@group(0) @binding(6) var<uniform> op: vec4u; // stage, scale, radius, kind
const Y = vec3f(.2126,.7152,.0722);
fn rgb(i:u32)->vec3f { return vec3f(p[i],p[i+1],p[i+2]); }
fn pos(xy:vec2u)->u32 { return xy.y*u32(p[0])+xy.x; }
fn pixel(xy:vec2u)->vec3f {
    let v=src[pos(xy)];
    return vec3f(unpack2x16unorm(v.x),unpack2x16unorm(v.y).x);
}
fn put(xy:vec2u,c:vec3f) {
    dst[pos(xy)]=vec2u(pack2x16unorm(c.xy),pack2x16unorm(vec2f(c.z,1)));
}
fn coverage(xy:vec2u)->f32 {
    if p[20]==0 {return 1.;}
    let d=(vec2f(xy)+.5)*2/vec2f(p[0],p[1])-1-vec2f(p[21],p[22]);
    let v=vec2f(dot(d,vec2f(p[25],p[26])),dot(d,vec2f(-p[26],p[25])));
    let halfsize=vec2f(p[23],p[24])*.5;
    let f=max(.002,p[27]);
    var m=0.;
    if p[20]==1 { m=1-smoothstep(1-f,1+f,length(v/halfsize)); }
    else if p[20]==2 {
        let q=abs(v)-halfsize;
        m=1-smoothstep(-f*.65,f*.65,length(max(q,vec2f(0)))+min(max(q.x,q.y),0.));
    } else { m=clamp(.5-v.y/(2*max(.003,f*.85)),0.,1.); }
    return select(m,1-m,p[28]>0);
}
fn display(v:vec3f)->vec3f {
    return select(1.055*pow(max(v,vec3f(0)),vec3f(1./2.4))-.055,12.92*v,v<=vec3f(.0031308));
}
fn curve(ch:u32,x:f32)->f32 {
    let t=clamp(x,0.,1.)*255;
    let i=96u+256u*ch+u32(t);
    return mix(p[i],p[min(i+1,351u+256u*ch)],fract(t));
}
fn lut(v:vec3f)->vec3f {
    let n=u32(p[80]);
    let a=clamp((v-rgb(81))/(rgb(84)-rgb(81)),vec3f(0),vec3f(1))*f32(n-1);
    let b=min(vec3u(a),vec3u(n-2));
    let offset=1120u+3u*(b.x+n*(b.y+n*b.z));
    var f=a-vec3f(b);
    var s=vec3u(3,3*n,3*n*n);
    if f.x<f.y {f=f.yxz; s=s.yxz;}
    if f.y<f.z {f=f.xzy; s=s.xzy;}
    if f.x<f.y {f=f.yxz; s=s.yxz;}
    let i=offset+s.x;
    let j=i+s.y;
    return rgb(offset)*(1-f.x)+rgb(i)*(f.x-f.y)+rgb(j)*(f.y-f.z)+rgb(j+s.z)*f.z;
}
fn grade(c:vec3f)->vec3f {
    var v=select(pow((c+.055)/1.055,vec3f(2.4)),c/12.92,c<=vec3f(.04045));
    if p[13]>0 {
        let x=max((c-.055)/.915,vec3f(0));
        let z=.018*x+.162*pow(x/.365,vec3f(2.55));
        v=max(vec3f(0),vec3f(dot(z,vec3f(1.16,-.11,-.05)),dot(z,vec3f(-.07,1.14,-.07)),dot(z,vec3f(-.03,-.10,1.13))));
    }
    v*=exp2(p[2]);
    if p[30]>0 {
        let lms=vec3f(dot(v,vec3f(.31399022,.63951294,.04649755)),dot(v,vec3f(.15537241,.75789446,.08670142)),dot(v,vec3f(.01775239,.10944209,.87256922)))*rgb(31);
        v=max(vec3f(0),vec3f(dot(lms,vec3f(5.47221206,-4.64196010,.16963708)),dot(lms,vec3f(-1.1252419,2.29317094,-.1678952)),dot(lms,vec3f(.02980165,-.19318073,1.16364789))));
    }
    if p[34]>0 {
        let y=dot(v,Y);
        let toe=1-smoothstep(0.,.22,y);
        var l=max(0.,y+p[3]*.065*toe*toe);
        l*=exp2(p[4]*.85*smoothstep(.14,.85,l));
        l*=exp2(p[5]*1.15*(1-smoothstep(.005,.36,l)));
        l*=exp2(p[6]*.95*smoothstep(.24,.95,l));
        if l>1e-5 {l=.18*pow(l/.18,p[7]);}
        if y>1e-5 {v*=min(12.,l/y);} else {v+=vec3f(l);}
    }
    if p[35]>0 {
        let lms=pow(max(vec3f(0),vec3f(dot(v,vec3f(.41222147,.53633254,.05144599)),dot(v,vec3f(.21190350,.68069955,.10739696)),dot(v,vec3f(.08830246,.28171884,.62997870)))),vec3f(1./3.));
        var l=dot(lms,vec3f(.21045426,.79361779,-.00407205));
        let ab=vec2f(dot(lms,vec3f(1.9779985,-2.42859221,.45059371)),dot(lms,vec3f(.02590404,.78277177,-.80867577)));
        let gamma=exp2(-p[8]*.85);
        l=select(1+(l-1)/gamma,pow(max(l,0.),gamma),l<=1);
        let chroma=length(ab);
        var h=atan2(ab.y,ab.x);
        let hue=(degrees(h)+360)%360;
        let dist=abs((hue+135)%360-180);
        let mute=1-min(1.,chroma/.24);
        var sat=chroma*(1+p[9])*(1+p[10]*.95*mute*mute*(.55+.45*min(dist/28,1.)));
        if p[36]>0 && chroma>.004 {
            var d=vec3f(0);
            for(var k=0u;k<8;k++){
                let i=48u+4u*k;
                let diff=(hue+511-p[i])%360-180;
                let span=select((p[48+4*((k+1)%8)]+360-p[i])%360,(p[i]+360-p[48+4*((k+7)%8)])%360,diff<0);
                d+=rgb(i+1)*(.5+.5*cos(min(1.,abs(diff)/span)*3.14159265));
            }
            d*=min(chroma/.035,1.);
            h+=radians(36*d.x);
            sat=max(0.,sat*(1+d.y));
            l=max(0.,l+d.z*.22*min(chroma*3,1.));
        }
        let uv=select(vec2f(cos(h),sin(h))*sat,ab,chroma<1e-6);
        let z=max(vec3f(0),vec3f(l)+uv.x*vec3f(.39633778,-.10556135,-.08948418)+uv.y*vec3f(.21580376,-.06385417,-1.29148555));
        let t=z*z*z;
        v=max(vec3f(0),vec3f(dot(t,vec3f(4.07674166,-3.30771159,.23096993)),dot(t,vec3f(-1.268438,2.6097574,-.3413194)),dot(t,vec3f(-.00419609,-.70341861,1.7076147))));
    }
    if p[37]>0 {
        let y=display(vec3f(clamp(dot(v,Y),0.,1.))).x;
        let d=rgb(38)*(1-y)*(1-y)+rgb(41)*4*y*(1-y)+rgb(44)*y*y;
        v=max(vec3f(0),v+d*(.25+.85*v));
    }
    if p[11]>0 {
        let peak=max(v.x,max(v.y,v.z));
        let z=vec4f(v,dot(v,Y));
        let q=min(z,vec4f(.82))+.18*tanh(max(vec4f(0),(z-.82)/.18));
        v=mix(q.xyz,vec3f(q.w),pow(clamp((peak-.90)/1.6,0.,1.),1.35)*.72);
    }
    v=display(v);
    if p[12]>0 {v=vec3f(curve(1,curve(0,v.x)),curve(2,curve(0,v.y)),curve(3,curve(0,v.z)));}
    if p[80]>0 {v=mix(v,lut(v),p[87]);}
    return clamp(v,vec3f(0),vec3f(1));
}

fn yuv(c:vec3f)->vec3f {
    let y=dot(c,Y);
    return vec3f(y,c.b-y,c.r-y);
}
fn denoise(xy:vec2u,c:vec3f,m:f32)->vec3f {
    let a=yuv(c);
    let s=p[14];
    let sigma=(vec2f(7,18)+s*vec2f(24,54))*(1+.35*(1-a.x))/255;
    var w=vec3f(1,.65,.65);
    var total=a*w;
    let size=vec2i(i32(p[0]),i32(p[1]));
    for(var dy=-2;dy<=2;dy++){
        for(var dx=-2;dx<=2;dx++){
            let r=dx*dx+dy*dy;
            if r==0 || r>4 || (r==4 && (s<.45 || min(size.x,size.y)<5)) {continue;}
            let b=yuv(pixel(vec2u(clamp(vec2i(xy)+vec2i(dx,dy),vec2i(0),size-1))));
            let d=b-a;
            let dist=vec2f(d.x*d.x,.3*d.x*d.x+dot(d.yz,d.yz));
            let weight=select(select(.4,.55,r==2),1.35,r==1)/(1+dist/(sigma*sigma));
            w+=weight.xyy;
            total+=b*weight.xyy;
        }
    }
    let z=mix(a,total/w,min(vec3f(1),m*(.3+.7*s)*vec3f(1,1.15,1.15)));
    return clamp(vec3f(z.x+z.z,z.x-(.2126*z.z+.0722*z.y)/.7152,z.x+z.y),vec3f(0),vec3f(1));
}
fn guide(xy:vec2u,sz:vec2u)->f32 {
    let d=sz-1;
    let uv=vec2f(xy)*vec2f(d)/vec2f(p[0]-1,p[1]-1);
    let a=min(vec2u(uv),d);
    let b=min(a+1,d);
    let t=fract(uv);
    return mix(mix(plane[a.y*sz.x+a.x].x,plane[a.y*sz.x+b.x].x,t.x),
               mix(plane[b.y*sz.x+a.x].x,plane[b.y*sz.x+b.x].x,t.x),t.y);
}
fn guide_value(xy:vec2u,sz:vec2u)->f32 {
    if op.w!=1 {return dot(pixel(xy*op.y),Y);}
    let start=min(xy*op.y,sz-1);
    let end=min(start+op.y,sz);
    let stride=max(vec2u(1),(end-start)/3);
    var sum=0.;
    var count=0.;
    for(var y=start.y;y<end.y;y+=stride.y){
        for(var x=start.x;x<end.x;x+=stride.x){sum+=dot(pixel(vec2u(x,y)),Y);count+=1;}
    }
    return sum/count;
}
// Stages 2..6: guided filter, using separable local means.
fn filter_pass(xy:vec2u,sz:vec2u,full:vec2u) {
    let i=xy.y*sz.x+xy.x;
    if op.x==2 {
        let v=guide_value(xy,full);
        plane[i]=vec2f(v,v*v);
        return;
    }
    let horizontal=op.x==3 || op.x==5;
    let axis=select(1u,0u,horizontal);
    var coord=xy;
    var sum=vec2f(0);
    let first=max(xy[axis],op.z)-op.z;
    let last=min(sz[axis]-1,xy[axis]+op.z);
    for(var k=first;k<=last;k++){
        coord=select(vec2u(xy.x,k),vec2u(k,xy.y),horizontal);
        let j=coord.y*sz.x+coord.x;
        if horizontal {sum+=plane[j];} else {sum+=tmp[j];}
    }
    let mean=sum/f32(last-first+1);
    if horizontal {tmp[i]=mean;}
    else if op.x==4 {
        let variance=max(mean.y-mean.x*mean.x,0.);
        let eps=select(select(.035,.008,op.w==2),.032,op.w==1);
        let a=variance/(variance+eps);
        plane[i]=vec2f(a,(1-a)*mean.x);
    } else {
        let q=mean.x*guide_value(xy,full)+mean.y;
        plane[i]=vec2f(q,0);
        if op.w==2 {fine[i]=q;}
    }
}
@compute @workgroup_size(16,16)
fn main(@builtin(global_invocation_id) id:vec3u) {
    let xy=id.xy;
    let full=vec2u(u32(p[0]),u32(p[1]));
    let sz=max(vec2u(2),(full+op.y-1)/op.y);
    if op.x>=2 && op.x<=6 {
        if all(xy<sz) {filter_pass(xy,sz,full);}
        return;
    }
    if any(xy>=full) {return;}
    let c=pixel(xy);
    let m=coverage(xy);
    let inside=all(xy>vec2u(0)) && all(xy+1<full);
    var v=c;
    if op.x==1 {
        if inside && p[14]>0 {v=denoise(xy,c,m);}
        if p[11]+p[12]+p[80]>0 && m>0 {v=mix(v,grade(v),m);}
    }
    let l=dot(c,Y);
    if op.x==7 {
        let env=guide(xy,sz);
        let z=.65*env+.35*l;
        let hi=smoothstep(.62,.98,z);
        let sh=(1-smoothstep(.02,.38,z))*smoothstep(.004,.045,l);
        let new_l=clamp(l+m*p[15]*(hi*(.28*(l-env)-.62*max(z-.62,0.))+sh*(.22*(l-env)+.92*max(.38-z,0.))),0.,1.);
        if l>1e-4 {v=c*clamp(new_l/l,.25,3.5);}
        let peak=max(v.x,max(v.y,v.z));
        if peak>1 {v=mix(v,vec3f(new_l),(peak-1)/max(1e-4,peak-new_l));}
    }
    if op.x==8 {
        var delta=0.;
        if abs(p[16])>0 {delta+=(l-fine[pos(xy)])*p[16]*1.15;}
        if abs(p[17])>0 {delta+=(l-guide(xy,sz))*p[17]*.9*(.25+3*l*(1-l));}
        delta=clamp(delta*m,-.28,.28);
        if abs(delta)>1e-5 {
            if l>1e-4 {v=c*clamp(clamp(l+delta,0.,1.)/l,.35,2.5);}
            else {v=c+delta;}
        }
    }
    if op.x==9 && inside {
        let u=dot(pixel(xy-vec2u(0,1)),Y);
        let d=dot(pixel(xy+vec2u(0,1)),Y);
        let a=dot(pixel(xy-vec2u(1,0)),Y);
        let b=dot(pixel(xy+vec2u(1,0)),Y);
        let span=max(l,max(max(a,b),max(u,d)))-min(l,min(min(a,b),min(u,d)));
        v=c+clamp((l-.25*(a+b+u+d))*p[18]*1.15*m*(1-.55*span),-36./255.,36./255.);
    }
    put(xy,v);
}

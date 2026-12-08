"""RynthV phrase slicer, inspired by Vocal2Midi's Smart/Heuristic slicers.
Independent implementation: contiguous core intervals, bounded overlap,
absolute sample coordinates, optional RMVPE mask, no destructive trimming.
"""
import math
import unicodedata


def plan_slices(mono, voiced=None, min_sec=8, max_sec=22):
    import numpy as np
    x=np.asarray(mono,dtype=np.float32)
    if x.ndim!=1 or not len(x) or not np.isfinite(x).all():
        raise ValueError("Slicer requires nonempty finite mono audio")
    if not (math.isfinite(min_sec) and math.isfinite(max_sec)
            and 2<=min_sec<=max_sec<=30):
        raise ValueError("Slice bounds must satisfy 2 <= min <= max <= 30 seconds")
    hop=160
    count=(len(x)+hop-1)//hop
    blocks=np.pad(x,(0,count*hop-len(x))).reshape(count,hop)
    power=np.mean(blocks*blocks,axis=1,dtype=np.float64)
    energy=np.sqrt(np.convolve(np.pad(power,(1,2),mode="edge"),np.full(4,.25),mode="valid"))
    if voiced is not None:
        voiced=np.asarray(voiced,dtype=bool)
        if voiced.shape!=(count,):
            raise ValueError("RMVPE mask does not match slice audio timeline")
    minimum=math.ceil(min_sec*100)
    maximum=math.floor(max_sec*100)
    quiet=max(1e-5,min(.01,float(np.percentile(energy,90))*.10))
    slices=[]
    pos=0
    while count-pos>maximum:
        lo=pos+minimum
        hi=pos+maximum
        # Avoid a short final fragment when both adjacent cores can fit.
        if count-hi<minimum and count-minimum>=lo:
            hi=count-minimum
        target=(lo+hi)/2
        window=energy[lo:hi+1]
        safe=window<=quiet
        if voiced is not None:
            safe &= ~voiced[lo:hi+1]
        # Long jointly quiet/unvoiced runs are the safest cuts. Use their
        # center, preferring a more balanced duration in ties.
        padded=np.r_[False,safe,False].astype(np.int8)
        edges=np.diff(padded)
        starts=np.flatnonzero(edges==1)
        ends=np.flatnonzero(edges==-1)
        runs=[(int(a),int(b)) for a,b in zip(starts,ends) if b-a>=12]
        if runs:
            a,b=max(runs,key=lambda ab:(ab[1]-ab[0],-abs(lo+(ab[0]+ab[1]-1)/2-target)))
            cut=lo+(a+b-1)//2
            reason="quiet-unvoiced" if voiced is not None else "quiet"
        else:
            # An unvoiced consonant is not automatically a safe break.
            # Prefer low-energy neighborhoods and longer unvoiced spans;
            # fall back to an energy valley if the entire window is voiced.
            db=20*np.log10(np.maximum(window,1e-8))
            cost=db+2*np.abs(np.arange(lo,hi+1)-target)/max(1,hi-lo)
            if voiced is not None:
                uv=(~voiced).astype(np.float64)
                density=np.convolve(np.pad(uv,(5,5),mode="edge"),np.ones(11)/11,mode="valid")
                cost-=8*density[lo:hi+1]
            cut=lo+int(np.argmin(cost))
            reason="energy-valley"
        if not pos<cut<=pos+maximum:
            raise RuntimeError("Slicer failed to advance")
        slices.append((pos*hop,min(len(x),cut*hop),reason))
        pos=cut
    if pos*hop<len(x):
        slices.append((pos*hop,len(x),"end"))
    return slices


def normalized(s):
    return unicodedata.normalize("NFKC",s).casefold().replace("’","'").strip()


def absolute_labels(parts,total_samples,rate=16000):
    duration=total_samples/rate
    groups=[]
    for idx,(a,b,left,right,labels) in enumerate(parts):
        if not 0<=left<=a<b<=right<=total_samples:
            raise ValueError("Invalid slice coordinates")
        group=[]
        for label in labels:
            t0,t1=float(label["start"]),float(label["end"])
            if not math.isfinite(t0) or not math.isfinite(t1):
                continue
            start=max(left/rate,min(right/rate,left/rate+t0))
            end=max(start,min(right/rate,left/rate+t1))
            word=str(label["text"]).strip()
            if end<=start or not word:
                continue
            center=(start+end)*.5
            group.append(dict(start=start,end=end,text=word,part=idx,
                              owned=a/rate<=center<b/rate or (b==total_samples and center==duration),
                              complete=start>left/rate+.015 and end<right/rate-.015))
        groups.append(group)
    return groups


def _overlap(a,b):
    return max(0.0,min(a["end"],b["end"])-max(a["start"],b["start"]))


def japanese_key(text):
    text=normalized(text)
    # Orthographic kana differences are not different sung syllables.
    return "".join(chr(ord(c)-0x60) if 0x30a1<=ord(c)<=0x30f6 else c
                   for c in text if not c.isspace() and not unicodedata.category(c).startswith("P"))

def _is_japanese(text):
    return any(0x3041<=ord(c)<=0x30fa for c in text)

def _boundary_pairs(left,right):
    """Maximum-weight monotone one-to-one matches. Repeated words remain
    distinct unless their actual time intervals overlap substantially."""
    n,m=len(left),len(right)
    if n*m>4096:
        return []
    cost=[[0.0]*(m+1) for _ in range(n+1)]
    back=[bytearray(m+1) for _ in range(n+1)]
    for i in range(1,n+1):
        for j in range(1,m+1):
            a,b=left[i-1],right[j-1]
            best,op=cost[i-1][j],1
            if cost[i][j-1]>best:
                best,op=cost[i][j-1],2
            overlap=_overlap(a,b)
            shortest=min(a["end"]-a["start"],b["end"]-b["start"])
            centers=abs((a["start"]+a["end"]-b["start"]-b["end"])*.5)
            same=normalized(a["text"])==normalized(b["text"])
            if not same and (_is_japanese(a["text"]) or _is_japanese(b["text"])):
                k=japanese_key(a["text"])
                same=bool(k) and k==japanese_key(b["text"])
            if (same and overlap>=.5*shortest
                    and centers<=.18):
                score=cost[i-1][j-1]+overlap/max(shortest,1e-9)
                if score>=best:
                    best,op=score,3
            cost[i][j]=best
            back[i][j]=op
    pairs=[]
    i,j=n,m
    while i and j:
        op=back[i][j]
        if op==3:
            pairs.append((left[i-1],right[j-1]))
            i-=1;j-=1
        elif op==1:i-=1
        else:j-=1
    return pairs[::-1]


def _group_matches(left,right,consumed):
    """Reconcile a whole Japanese token with 2–4 adjacent smaller tokens.
    Require exact kana/character sequence, substantial temporal overlap
    and a unique counterpart. Never split or estimate timestamps."""
    candidates=[]
    def scan(whole,parts):
        for item in whole:
            if id(item) in consumed or not _is_japanese(item["text"]):continue
            key=japanese_key(item["text"])
            if len(key)<2:continue
            matches=[]
            for j,first in enumerate(parts):
                if id(first) in consumed or _overlap(item,first)<=0:continue
                for end in range(j+2,min(len(parts),j+4)+1):
                    group=parts[j:end]
                    if any(id(x) in consumed for x in group):break
                    if any(b["start"]-a["end"]>.05 for a,b in zip(group,group[1:])):break
                    combined="".join(japanese_key(x["text"]) for x in group)
                    if combined!=key:continue
                    a,b=group[0]["start"],group[-1]["end"]
                    overlap=max(0,min(item["end"],b)-max(item["start"],a))
                    longest=max(b-a,item["end"]-item["start"])
                    if overlap>=.8*longest and abs((a+b-item["start"]-item["end"])*.5)<=.08:
                        matches.append(group)
            if len(matches)==1:candidates.append((item,matches[0]))
    scan(left,right);scan(right,left)
    counts={}
    for item,group in candidates:
        for x in [item,*group]:counts[id(x)]=counts.get(id(x),0)+1
    return [(item,group) for item,group in candidates
            if all(counts[id(x)]==1 for x in [item,*group])]

def merge_labels(parts,total_samples,rate=16000,with_owners=False):
    """Reconcile boundary observations before core ownership filtering.
    An unowned token is rescued only when both slices observed it, or
    a complete crossing token has no competing owned observation."""
    groups=absolute_labels(parts,total_samples,rate)
    consumed=set()
    merged=[]
    for i in range(len(groups)-1):
        a,b,_,right,_=parts[i]
        next_a,_,left,_,_=parts[i+1]
        if b!=next_a:continue
        lo,hi=left/rate,right/rate
        left_items=[x for x in groups[i] if x["end"]>lo and x["start"]<hi and id(x) not in consumed]
        right_items=[x for x in groups[i+1] if x["end"]>lo and x["start"]<hi and id(x) not in consumed]
        for x,y in _boundary_pairs(left_items,right_items):
            consumed.update((id(x),id(y)))
            # Prefer the observation with full context, then core ownership.
            choice=max((x,y),key=lambda p:(p["complete"],p["owned"],p["end"]-p["start"]))
            item=dict(choice)
            # Owner follows the chosen complete observation's absolute
            # midpoint, not the slice that happened to recognize it.
            item["part"]=i if (item["start"]+item["end"])*.5<b/rate else i+1
            item["owned"]=True
            merged.append(item)
        for whole,group in _group_matches(left_items,right_items,consumed):
            consumed.update(id(x) for x in [whole,*group])
            # Prefer finer measured timings only when all pieces have
            # complete context. Otherwise keep the full observation.
            chosen=group if all(x["complete"] for x in group) else [whole]
            for x in chosen:
                item=dict(x)
                item["part"]=i if (item["start"]+item["end"])*.5<b/rate else i+1
                item["owned"]=True
                merged.append(item)
    owned=merged+[x for g in groups for x in g if id(x) not in consumed and x["owned"]]
    # Rescue a complete token which crosses a core boundary but whose center
    # falls in the neighboring core. Never rescue a wholly context-only word.
    for i,g in enumerate(groups):
        a,b,_,_,_=parts[i]
        for x in g:
            if id(x) in consumed or x["owned"] or not x["complete"]:continue
            boundary=a/rate if x["end"]<=b/rate else b/rate
            if not x["start"]<boundary<x["end"] or x["end"]-x["start"]<.04:continue
            if any(_overlap(x,y)>.02 for y in owned if y["end"]>x["start"] and y["start"]<x["end"]):continue
            item=dict(x)
            center=(x["start"]+x["end"])*.5
            j=i-1 if center<a/rate else i+1
            if j<0 or j>=len(parts):continue
            if not parts[j][0]/rate<=center<parts[j][1]/rate:continue
            item["part"]=j;item["owned"]=True
            owned.append(item)
    owned.sort(key=lambda x:(x["start"],x["end"],x["part"]))
    result=[]
    for item in owned:
        item=dict(item)
        if result:
            prev=result[-1]
            item["start"]=max(item["start"],prev["end"])
        if item["end"]>item["start"]:
            keep=("start","end","text","part") if with_owners else ("start","end","text")
            result.append({k:item[k] for k in keep})
    return result

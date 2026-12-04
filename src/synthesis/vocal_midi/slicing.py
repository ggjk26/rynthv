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


def merge_labels(parts, total_samples, rate=16000):
    """parts: (core start, core end, context start, context end, local labels).
    A timestamp is owned by the core containing its center. Adjacent chunks
    can repeat a boundary token; merge only matching, overlapping tokens
    from different chunks, not legitimate consecutive repeated lyrics.
    """
    duration=total_samples/rate
    candidates=[]
    for idx,(a,b,left,right,labels) in enumerate(parts):
        for label in labels:
            start=max(left/rate,min(right/rate,left/rate+float(label["start"])))
            end=max(start,min(right/rate,left/rate+float(label["end"])))
            center=(start+end)*.5
            if end<=start or not (a/rate<=center<b/rate or (b==total_samples and center==duration)):
                continue
            word=str(label["text"]).strip()
            if word:
                candidates.append(dict(start=start,end=end,text=word,part=idx))
    candidates.sort(key=lambda x:(x["start"],x["end"],x["part"]))
    result=[]
    def normalized(s):
        return unicodedata.normalize("NFKC",s).casefold()
    for item in candidates:
        if result:
            prev=result[-1]
            overlap=min(item["end"],prev["end"])-max(item["start"],prev["start"])
            if (prev["part"]!=item["part"] and normalized(prev["text"])==normalized(item["text"])
                    and overlap>=.5*min(prev["end"]-prev["start"],item["end"]-item["start"])):
                prev["end"]=max(prev["end"],item["end"])
                continue
            item["start"]=max(item["start"],prev["end"])
        if item["end"]>item["start"]:
            result.append(item)
    return [{k:v for k,v in item.items() if k!="part"} for item in result]

"""Conservative global English, Japanese and Mandarin reference matching for sliced ASR.

Inspired by Vocal2Midi's sequence alignment, but does not implement its
pronunciation-language processors. Text tokens are aligned monotonically;
only unambiguous exact anchors can assign reference text to audio slices.
"""
import re
import unicodedata
from array import array

_WORD=re.compile(r"[^\W_]+(?:['’][^\W_]+)*",re.UNICODE)


def is_cjk(c):
    p=ord(c)
    return (0x3400<=p<=0x9fff or 0xf900<=p<=0xfaff or
            0x20000<=p<=0x323af or 0x3041<=p<=0x309f or
            0x30a1<=p<=0x30ff)

def words(text,language="English"):
    text=unicodedata.normalize("NFKC",text)
    if language=="English":
        return _WORD.findall(text)
    if language not in ("Japanese","Chinese"):
        raise ValueError("Unsupported reference language")
    result=[]
    for word in _WORD.findall(text):
        pending=""
        for c in word:
            if is_cjk(c):
                if pending:result.append(pending);pending=""
                result.append(c)
            else:
                pending+=c
        if pending:result.append(pending)
    return result

def key(word,language="English"):
    word=word.casefold().replace("’","'")
    if language=="Japanese":
        # Compare kana scripts without replacing kanji with guessed readings.
        word="".join(chr(ord(c)-0x60) if 0x30a1<=ord(c)<=0x30f6 else c for c in word)
    return word

def join_words(tokens,language):
    if language=="English":return " ".join(tokens)
    result=""
    for token in tokens:
        if result and not is_cjk(result[-1]) and not is_cjk(token[0]):
            result+=" "
        result+=token
    return result


def _table(a,b):
    n,m=len(a),len(b)
    rows=[array("H",range(m+1))]
    for i in range(1,n+1):
        prev=rows[-1]
        row=array("H",[i])
        for j in range(1,m+1):
            row.append(min(prev[j]+1,row[j-1]+1,prev[j-1]+(a[i-1]!=b[j-1])))
        rows.append(row)
    return rows


def assign_reference(reference,labels,part_count,language="English"):
    """Return a complete partition of reference tokens by slice.
    Refuse weak/ambiguous anchors rather than assigning a repeated chorus
    to the wrong occurrence. A missed word inside a confidently bounded
    slice may be restored by the forced aligner; no times are invented."""
    ref=words(reference,language)
    obs=[]
    for item in labels:
        owner=item["part"]
        if not 0<=owner<part_count:
            raise ValueError("Invalid ASR slice owner")
        for word in words(item["text"],language):
            obs.append((key(word,language),owner))
    a=[x[0] for x in obs];b=[key(x,language) for x in ref]
    if not a or not b or len(a)>4096 or len(b)>4096 or len(a)*len(b)>2_000_000:
        raise ValueError("Reference alignment is empty or exceeds the bounded matching budget")
    if any(x[1]>y[1] for x,y in zip(obs,obs[1:])):
        raise ValueError("ASR slice ownership is not chronological; review boundaries")
    forward=_table(a,b)
    reverse=_table(a[::-1],b[::-1])
    n,m=len(a),len(b)
    optimum=forward[n][m]
    if optimum/max(n,m)>.30:
        raise ValueError("Reference differs too much from ASR (over 30% token edits); check lyrics")
    # All optimal edit paths are considered. An observed exact token is a
    # reliable anchor only if it cannot instead be deleted/substituted or
    # mapped to another repeated reference token on any optimal path.
    anchors=[]
    for i in range(n):
        possible=[]
        nonmatch=False
        for j in range(m+1):
            prefix=forward[i][j]
            if prefix+1+reverse[n-i-1][m-j]==optimum:
                nonmatch=True
            if j<m:
                equal=a[i]==b[j]
                if prefix+(not equal)+reverse[n-i-1][m-j-1]==optimum:
                    if equal:possible.append(j)
                    else:nonmatch=True
        if len(possible)==1 and not nonmatch:
            anchors.append((i,possible[0],obs[i][1]))
    if len(anchors)<.65*max(n,m):
        raise ValueError("Reference anchors are ambiguous or too sparse; use direct known-text alignment")
    by_part=[[] for _ in range(part_count)]
    for i,j,p in anchors:
        by_part[p].append((i,j))
    active=[i for i,g in enumerate(by_part) if g]
    observed_parts={p for _,p in obs}
    if observed_parts!=set(active):
        raise ValueError("One or more recognized slices lack unique reference anchors")
    if not active:raise ValueError("No confident reference slices")
    # Empty ASR slices are not assigned arbitrary words. Across each
    # active slice boundary the closest stable anchors must be consecutive
    # in the reference; otherwise the missing words cannot be assigned
    # safely to either side without an acoustic boundary.
    cuts=[0]
    for p,q in zip(active,active[1:]):
        last=by_part[p][-1][1];first=by_part[q][0][1]
        if first!=last+1:
            raise ValueError("Uncertain lyric assignment at a slice boundary; try longer slices")
        if language=="Japanese" and key(ref[first],language) in "ぁぃぅぇぉゃゅょゎっー":
            raise ValueError("Reference slice boundary cuts a Japanese mora; use longer slices")
        cuts.append(first)
    cuts.append(m)
    output={}
    for idx,p in enumerate(active):
        lo,hi=cuts[idx:idx+2]
        matched=len(by_part[p])
        if hi<=lo or matched<.6*(hi-lo):
            raise ValueError("Insufficient reference anchors in a slice")
        # Bound leading/trailing omissions and interior gaps; allow a
        # couple of missed tokens but never hallucinate an entire line.
        points=[j for _,j in by_part[p]]
        if points[0]-lo>2 or hi-1-points[-1]>2 or any(y-x>3 for x,y in zip(points,points[1:])):
            raise ValueError("Unanchored reference phrase; review the supplied lyrics")
        output[p]=join_words(ref[lo:hi],language)
    if sum(len(words(v,language)) for v in output.values())!=m:
        raise ValueError("Reference partition lost words")
    return output,len(anchors),optimum


def stitch_reference(parts,assigned,local_results,total_samples,rate=16000,language="English"):
    """Keep measured aligner times, reject substantial overlap and verify
    the complete reference token sequence. No interpolation is performed."""
    expected=[];result=[]
    for i,text in sorted(assigned.items()):
        a,b,left,right,_=parts[i]
        labels=local_results[i]
        tokens=[key(w,language) for w in words(text,language)]
        observed=[key(w,language) for item in labels for w in words(item["text"],language)]
        if tokens!=observed:
            raise ValueError(f"Reference aligner lost or changed words in slice {i+1}")
        expected.extend(tokens)
        for item in labels:
            start=left/rate+float(item["start"]);end=left/rate+float(item["end"])
            if not (0<=start<end<=total_samples/rate+.01 and start>=left/rate-.01 and end<=right/rate+.01):
                raise ValueError("Invalid reference alignment timestamp")
            start=max(start,left/rate);end=min(end,right/rate,total_samples/rate)
            center=(start+end)*.5
            if center<a/rate-.10 or center>b/rate+.10:
                raise ValueError("Reference word aligned outside its assigned slice")
            if result and start<result[-1]["end"]:
                if result[-1]["end"]-start>.05:
                    raise ValueError("Reference alignment overlaps across slices")
                start=result[-1]["end"]
            if end<=start:
                raise ValueError("Reference word has no usable duration")
            result.append(dict(start=start,end=end,text=item["text"]))
    if [key(w,language) for item in result for w in words(item["text"],language)]!=expected:
        raise ValueError("Reference alignment lost words")
    return result
